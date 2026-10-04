//! The panel: the active tab's panes, laid out by its split tree.
//!
//! Every pane of every tab keeps one mounted `.tn-pane` (a header shown
//! once a tab has several panes, a `stencil_termview::Grid`, a progress
//! bar and the exit/error card), so switching tabs never rebuilds a grid;
//! panes outside the active tab are hidden. Panes sit at percentages of the
//! stage, so the panel's resizes need no layout pass here; dividers are
//! 7 px grips over the split lines, dragged to change a split's ratio
//! (double-click: back to even). Unfocused panes are veiled, and a
//! headerless split marks its focused pane with a line along the top; the
//! zoomed pane fills the stage. With no tab open the stage shows the empty
//! state.
//!
//! **Motion.** When the active tab's arrangement changes (a split, a closed
//! pane, a moved or swapped pane, zoom, evening out; not a divider drag,
//! which follows the pointer) every pane glides from its old place to its
//! new one on `--out` (no overshoot): a split or a
//! close in [`SPLIT_MS`] (the new pane slides in from the split's edge
//! while its neighbor gives way), a move, swap or drop in [`MOVE_MS`],
//! zoom in [`ZOOM_MS`] (the siblings pushed off the edges, clipped, never
//! scaled). A pane that grows or only moves is laid out at its new place at
//! once and uncovered on `transform` and `clip-path`
//! ([`stencil_kit::motion::reveal`]; its grid resizes once, up front); one
//! that shrinks animates its box itself, so its grid reflows frame by
//! frame as it gives way, as under a divider drag; a new pane rides in
//! pinned to its moving edge; a closed pane's last frame slides out toward
//! the edge its neighbor takes over. The dividers travel with the panes
//! after them. Where panes are cards with a gap between them, a split's
//! two cards ride as one body and then pinch apart, and a closed pane's
//! card fuses into the neighbor taking its place ([`Seam`]). When the
//! Files pane hides, the panes grow into its room as into a closed
//! neighbor's ([`grow_from`]). Reduced motion rearranges at once.

use stencil_editor::FileView;
use stencil_kit::{
	DotState, Kbds, StatusDot,
	browser::{BrowserView, Page},
	motion::{Frame, OUT, Pin, Spring, flip, frames, px, ramp, reveal, timing},
};
use stencil_term::ProgressState;
use stencil_termview::{Grid, GridMenu, Options};
use stencil_ui::{
	Component, Event, EventKind, HiddenStyles, InlineStyle, NodeId, TimerId, WebEvent,
	anim::{AnimId, Fill, KeyframeSpec, Timing},
	css::{Length, Property, TimingFunction},
	gfx, ui,
};

use super::{Tern, commands::Command, find, menus, palette};
use crate::{
	gitinfo::Summary,
	layout::{Axis, Floor, Rect},
	profile,
	session::{Pane, display_path},
};

/// How long a bell marks a pane (ms): its terminal's ripple (stage.css
/// `tnRipBell`), the shorter edge flash inside it.
const BELL_MS: f64 = 1100.0;

/// How long files dropped onto a terminal ripple it (ms, stage.css
/// `tnRipDrop`).
const DROP_MS: f64 = 700.0;

/// How long the focus stripe takes to pass from one pane to another (ms;
/// the `tnFocus*` animations in stage.css run as long).
const HANDOFF_MS: f64 = 260.0;
/// The classes of a focus handoff ([`hand_off_focus`]).
const HANDOFF: [&str; 4] = ["was", "go-l", "go-r", "go-c"];

/// How long a split or a closed pane takes to settle (ms).
pub const SPLIT_MS: f64 = 180.0;
/// How long a split's [`Seam`] holds the two cards as one before it
/// pinches (ms): the new pane is most of the way in by then.
const SEAM_HOLD_MS: f64 = 90.0;
/// The seam's pinch spring (stiffness, damping): critically damped, in
/// about 0.3 s.
const SEAM_SPRING: (f64, f64) = (400.0, 40.0);
/// How deep each card's facing edge reaches into the seam's shape (px).
const SEAM_DEPTH: f64 = 24.0;
/// How long moved, swapped or dropped panes take to reach their new slots
/// (ms).
pub const MOVE_MS: f64 = 250.0;
/// How long zooming a pane in or out takes (ms).
pub const ZOOM_MS: f64 = 310.0;

/// Slack when comparing pane edges (fractions of the stage).
const EDGE_EPS: f32 = 0.001;

/// Columns every split pane keeps at least ([`floor`]).
const MIN_COLS: f32 = 12.0;
/// Rows every split pane keeps at least below its header ([`floor`]).
const MIN_ROWS: f32 = 3.0;

/// What the stage laid out last: the tab and its panes' and dividers'
/// places (fractions of the stage).
#[derive(Clone, Debug, Default, PartialEq)]
struct Laid {
	/// The tab.
	tab:      u64,
	/// Its focused pane fills it.
	zoomed:   bool,
	/// Its visible panes' rectangles.
	panes:    Vec<(u64, Rect)>,
	/// Its dividers: split, axis, position.
	dividers: Vec<(u64, Axis, f32)>,
}

/// A rearrangement under way.
#[derive(Debug, Default)]
struct Motion {
	/// Panes leaving the arrangement (a zooming pane's siblings), laid out
	/// at their old place until it ends.
	held:   Vec<(u64, Rect)>,
	/// The panes', ghosts' and dividers' animations.
	anims:  Vec<AnimId>,
	/// Closed panes' last frames, sliding out.
	ghosts: Vec<NodeId>,
	/// The end.
	timer:  Option<TimerId>,
}

/// Panes with their [`Path`]s.
type Paths = Vec<(u64, Path)>;

/// Two cards meeting across a gap as a pane splits or closes
/// ([`open_seams`]): a new pane's card rides out of the one it split as one
/// body and pinches off it; a closed pane's card fuses into its neighbor's
/// as that one takes its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seam {
	/// The pane that stays: the pane split, or the closed pane's neighbor.
	kept:  u64,
	/// The new pane, or the closed one.
	moved: u64,
	/// The moved pane closes: the cards fuse rather than part.
	fuses: bool,
}

/// Seams under way, outlasting the [`Motion`] that opened them.
#[derive(Debug)]
struct Seams {
	/// The `.tn-seam` bridges.
	nodes:   Vec<NodeId>,
	/// Their travel and pinch.
	anims:   Vec<AnimId>,
	/// The panes whose facing corners round as they part, and the side's
	/// class (`seam-l`/`-r`/`-t`/`-b`, stage.css).
	corners: Vec<(NodeId, &'static str)>,
	/// Their end.
	timer:   TimerId,
}

/// How one pane moves: from which rectangle to which, and how its box
/// gets there.
#[derive(Clone, Copy, Debug)]
struct Path {
	/// Where it starts (fractions).
	from: Rect,
	/// Where it ends.
	to:   Rect,
	/// How its box follows.
	how:  How,
}

/// How a pane's box follows its [`Path`].
#[derive(Clone, Copy, Debug)]
enum How {
	/// The box itself travels ([`travel`]): its grid reflows on the way.
	Live,
	/// The box stays laid out at `layout` while the rectangle is shown on
	/// `transform` and `clip-path` ([`reveal`]), its content kept to the
	/// `pin` edges.
	Reveal {
		/// Where the box is laid out meanwhile.
		layout: Rect,
		/// The edges its content keeps to.
		pin:    (Pin, Pin),
	},
}

/// What a pane's header shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Head {
	/// Program title or label.
	title:  String,
	/// Working directory, `~`-abbreviated.
	cwd:    String,
	/// Grid size.
	size:   (u16, u16),
	/// It is [busy](crate::session::Pane::busy).
	busy:   bool,
	/// The last command's failing status.
	failed: Option<i32>,
	/// The pane is zoomed.
	zoomed: bool,
	/// It floats (a PiP): whether it is expanded.
	float:  Option<bool>,
	/// Its tab has no other pane: the header shows no title.
	lone:   bool,
	/// It is an agent block.
	agent:  bool,
	/// Its directory's git summary (none outside a checkout).
	git:    Option<Summary>,
	/// A file block's state.
	file:   Option<FileHead>,
}

/// What a file block's header shows beyond a shell's.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileHead {
	/// Unsaved edits (the dot after the name).
	dirty:   bool,
	/// A preview block (the name in italics).
	preview: bool,
	/// A save is running (the dot turns into a ring).
	saving:  bool,
	/// Where the caret is, or the image's size (`Ln 12, Col 4`, `1920 × 1080`).
	facts:   String,
	/// The file's type icon (the header glyph; follows the shown file).
	icon:    stencil_icons::Icon,
}

/// What a pane's card shows over the grid.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Card {
	/// The program runs: no card.
	None,
	/// The program exited with a status.
	Exited(i32, String),
	/// The program could not start (why; whether it is a plugin block).
	Error(String, bool),
}

/// One mounted pane.
struct PaneView {
	/// Pane id.
	id:       u64,
	/// `.tn-pane`.
	root:     NodeId,
	/// `.tn-head`.
	bar:      NodeId,
	/// Header glyph (`.tn-glyph`).
	glyph:    NodeId,
	/// Header picture-in-picture button (pop out, or return to split).
	pipb:     NodeId,
	/// Header title.
	title:    NodeId,
	/// Header working directory.
	cwd:      NodeId,
	/// Header git part.
	git:      super::place::GitPart,
	/// Header status (running dot, failed exit).
	status:   NodeId,
	/// Header grid size.
	size:     NodeId,
	/// Header zoom button.
	zoom:     NodeId,
	/// `.tn-prog`, the progress bar.
	progress: NodeId,
	/// `.tn-card` host.
	card:     NodeId,
	/// `.tn-body`, which a ripple distorts.
	inner:    NodeId,
	/// What shows its body.
	body:     BodyView,
	/// Views of its program's surfaces.
	surfaces: super::surface::Views,
	/// Bells already flashed.
	bells:    u32,
	/// Ends the ripple (and bell flash) under way.
	ripple:   Option<TimerId>,
	/// The header last shown.
	head:     Option<Head>,
	/// The card last shown.
	shown:    Option<Card>,
	/// Progress last shown (the bar mounts hidden: none).
	prog:     Option<(ProgressState, u8)>,
}

/// The view of a pane's body, by its [`Body`](crate::session::Body).
enum BodyView {
	/// A program's terminal grid.
	Grid(Box<Grid>),
	/// A browser block's page.
	Web(Box<BrowserView>),
	/// A file block's file.
	File(Box<FileView>),
	/// A task-manager block's table.
	Procs(Box<super::procs::ProcsView>),
	/// A screen block's toolbar and display.
	Screen(Box<super::screen::ScreenView>),
	/// A git block's graph, inspector and diff surface.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Git(Box<super::git::GitView>),
	/// A git block where no git runs (a browser tab, iOS): a card.
	#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
	Git,
	/// A SQLite block's database.
	#[cfg(not(target_arch = "wasm32"))]
	Sqlite(Box<super::sqlite::SqliteView>),
	/// A SQLite block where databases can't open (the web client): its
	/// note.
	#[cfg(target_arch = "wasm32")]
	Sqlite(NodeId),
	/// A notebook block's cells and kernel.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Notebook(Box<super::notebook::NotebookView>),
	/// A notebook block where no kernel runs (the web client, iOS): its
	/// note.
	#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
	Notebook(NodeId),
	/// A board block's lanes and cards.
	Board(Box<super::board::BoardView>),
	/// A profile block's flame graph.
	Profile(Box<super::profiler::ProfilerView>),
}

impl BodyView {
	/// The terminal grid.
	fn grid(&self) -> Option<&Grid> {
		match self {
			Self::Grid(grid) => Some(grid),
			_ => None,
		}
	}

	/// The terminal grid, mutably.
	fn grid_mut(&mut self) -> Option<&mut Grid> {
		match self {
			Self::Grid(grid) => Some(grid),
			_ => None,
		}
	}

	/// The browser view.
	fn web(&self) -> Option<&BrowserView> {
		match self {
			Self::Web(web) => Some(web),
			_ => None,
		}
	}

	/// The browser view, mutably.
	fn web_mut(&mut self) -> Option<&mut BrowserView> {
		match self {
			Self::Web(web) => Some(web),
			_ => None,
		}
	}

	/// The file view.
	fn file(&self) -> Option<&FileView> {
		match self {
			Self::File(file) => Some(file),
			_ => None,
		}
	}

	/// The file view, mutably.
	fn file_mut(&mut self) -> Option<&mut FileView> {
		match self {
			Self::File(file) => Some(file),
			_ => None,
		}
	}

	/// The process view.
	fn procs(&self) -> Option<&super::procs::ProcsView> {
		match self {
			Self::Procs(procs) => Some(procs),
			_ => None,
		}
	}

	/// The process view, mutably.
	fn procs_mut(&mut self) -> Option<&mut super::procs::ProcsView> {
		match self {
			Self::Procs(procs) => Some(procs),
			_ => None,
		}
	}

	/// The screen view.
	fn screen(&self) -> Option<&super::screen::ScreenView> {
		match self {
			Self::Screen(screen) => Some(screen),
			_ => None,
		}
	}

	/// The screen view, mutably.
	fn screen_mut(&mut self) -> Option<&mut super::screen::ScreenView> {
		match self {
			Self::Screen(screen) => Some(screen),
			_ => None,
		}
	}

	/// The git view.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	fn git(&self) -> Option<&super::git::GitView> {
		match self {
			Self::Git(git) => Some(git),
			_ => None,
		}
	}

	/// The git view, mutably.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	fn git_mut(&mut self) -> Option<&mut super::git::GitView> {
		match self {
			Self::Git(git) => Some(git),
			_ => None,
		}
	}

	/// The SQLite view.
	#[cfg(not(target_arch = "wasm32"))]
	fn sqlite(&self) -> Option<&super::sqlite::SqliteView> {
		match self {
			Self::Sqlite(view) => Some(view),
			_ => None,
		}
	}

	/// The SQLite view, mutably.
	#[cfg(not(target_arch = "wasm32"))]
	fn sqlite_mut(&mut self) -> Option<&mut super::sqlite::SqliteView> {
		match self {
			Self::Sqlite(view) => Some(view),
			_ => None,
		}
	}

	/// The notebook view.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	fn notebook(&self) -> Option<&super::notebook::NotebookView> {
		match self {
			Self::Notebook(view) => Some(view),
			_ => None,
		}
	}

	/// The notebook view, mutably.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	fn notebook_mut(&mut self) -> Option<&mut super::notebook::NotebookView> {
		match self {
			Self::Notebook(view) => Some(view),
			_ => None,
		}
	}

	/// The board view.
	fn board(&self) -> Option<&super::board::BoardView> {
		match self {
			Self::Board(view) => Some(view),
			_ => None,
		}
	}

	/// The board view, mutably.
	fn board_mut(&mut self) -> Option<&mut super::board::BoardView> {
		match self {
			Self::Board(view) => Some(view),
			_ => None,
		}
	}

	/// The profile view.
	fn profiler(&self) -> Option<&super::profiler::ProfilerView> {
		match self {
			Self::Profile(view) => Some(view),
			_ => None,
		}
	}

	/// The profile view, mutably.
	fn profiler_mut(&mut self) -> Option<&mut super::profiler::ProfilerView> {
		match self {
			Self::Profile(view) => Some(view),
			_ => None,
		}
	}
}

/// A divider being dragged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drag {
	/// The split.
	split: u64,
	/// Its axis.
	axis:  Axis,
	/// Its area (fractions of the stage).
	area:  Rect,
}

/// The mounted stage.
#[derive(Default)]
pub struct Stage {
	/// `.tn-stage`.
	root:     NodeId,
	/// Every pane of every tab.
	panes:    Vec<PaneView>,
	/// Divider grips by split id.
	dividers: Vec<(u64, NodeId)>,
	/// A divider drag in progress.
	drag:     Option<Drag>,
	/// The arrangement last laid out.
	laid:     Option<Laid>,
	/// A rearrangement under way.
	motion:   Option<Motion>,
	/// Split seams pinching apart.
	seams:    Option<Seams>,
	/// The Font setting `--tv-font` was last set from ([`sync_face`]).
	face:     Option<String>,
	/// The tab and pane focused at the last sync ([`hand_off_focus`]).
	focus:    Option<(u64, u64)>,
	/// Counts focus handoffs, so a finished one leaves a newer one's classes.
	handoffs: u64,
}

impl Stage {
	/// `.tn-stage`, the panes' positioning box.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Whether a divider is being dragged (panes follow it live).
	pub const fn dividing(&self) -> bool {
		self.drag.is_some()
	}

	/// Pane `id`'s grid.
	pub fn grid_mut(&mut self, id: u64) -> Option<&mut Grid> {
		self
			.panes
			.iter_mut()
			.find(|v| v.id == id)
			.and_then(|v| v.body.grid_mut())
	}

	/// Pane `id`'s grid.
	pub fn grid(&self, id: u64) -> Option<&Grid> {
		self
			.panes
			.iter()
			.find(|v| v.id == id)
			.and_then(|v| v.body.grid())
	}

	/// Browser block `id`'s view.
	pub fn web(&self, id: u64) -> Option<&BrowserView> {
		self
			.panes
			.iter()
			.find(|v| v.id == id)
			.and_then(|v| v.body.web())
	}

	/// Browser block `id`'s view.
	pub fn web_mut(&mut self, id: u64) -> Option<&mut BrowserView> {
		self
			.panes
			.iter_mut()
			.find(|v| v.id == id)
			.and_then(|v| v.body.web_mut())
	}

	/// Every browser block's view with its block's id.
	pub fn webs(&self) -> impl Iterator<Item = (u64, &BrowserView)> {
		self
			.panes
			.iter()
			.filter_map(|v| Some((v.id, v.body.web()?)))
	}

	/// File block `id`'s view.
	pub fn file(&self, id: u64) -> Option<&FileView> {
		self
			.panes
			.iter()
			.find(|v| v.id == id)
			.and_then(|v| v.body.file())
	}

	/// File block `id`'s view.
	pub fn file_mut(&mut self, id: u64) -> Option<&mut FileView> {
		self
			.panes
			.iter_mut()
			.find(|v| v.id == id)
			.and_then(|v| v.body.file_mut())
	}

	/// Every file block's view with its block's id.
	pub fn files(&self) -> impl Iterator<Item = (u64, &FileView)> {
		self
			.panes
			.iter()
			.filter_map(|v| Some((v.id, v.body.file()?)))
	}

	/// Task-manager block `id`'s view.
	pub fn procs(&self, id: u64) -> Option<&super::procs::ProcsView> {
		self
			.panes
			.iter()
			.find(|v| v.id == id)
			.and_then(|v| v.body.procs())
	}

	/// Task-manager block `id`'s view.
	pub fn procs_mut(&mut self, id: u64) -> Option<&mut super::procs::ProcsView> {
		self
			.panes
			.iter_mut()
			.find(|v| v.id == id)
			.and_then(|v| v.body.procs_mut())
	}

	/// Every task-manager block's view.
	pub fn procs_views(&mut self) -> impl Iterator<Item = &mut super::procs::ProcsView> {
		self.panes.iter_mut().filter_map(|v| v.body.procs_mut())
	}

	/// Every task-manager block's view.
	pub fn procs_views_ref(&self) -> impl Iterator<Item = &super::procs::ProcsView> {
		self.panes.iter().filter_map(|v| v.body.procs())
	}

	/// Screen block `id`'s view.
	pub fn screen(&self, id: u64) -> Option<&super::screen::ScreenView> {
		self
			.panes
			.iter()
			.find(|v| v.id == id)
			.and_then(|v| v.body.screen())
	}

	/// Screen block `id`'s view, mutably.
	pub fn screen_mut(&mut self, id: u64) -> Option<&mut super::screen::ScreenView> {
		self
			.panes
			.iter_mut()
			.find(|v| v.id == id)
			.and_then(|v| v.body.screen_mut())
	}

	/// Every screen block's view.
	pub fn screen_views(&mut self) -> impl Iterator<Item = &mut super::screen::ScreenView> {
		self.panes.iter_mut().filter_map(|v| v.body.screen_mut())
	}

	/// Every screen block's view.
	pub fn screen_views_ref(&self) -> impl Iterator<Item = &super::screen::ScreenView> {
		self.panes.iter().filter_map(|v| v.body.screen())
	}

	/// Git block `id`'s view.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub fn git(&self, id: u64) -> Option<&super::git::GitView> {
		self
			.panes
			.iter()
			.find(|v| v.id == id)
			.and_then(|v| v.body.git())
	}

	/// Git block `id`'s view, mutably.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub fn git_mut(&mut self, id: u64) -> Option<&mut super::git::GitView> {
		self
			.panes
			.iter_mut()
			.find(|v| v.id == id)
			.and_then(|v| v.body.git_mut())
	}

	/// Every git block's view with its block's id, in mount order.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub fn gits(&self) -> impl Iterator<Item = (u64, &super::git::GitView)> {
		self
			.panes
			.iter()
			.filter_map(|v| Some((v.id, v.body.git()?)))
	}

	/// SQLite block `id`'s view.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn sqlite(&self, id: u64) -> Option<&super::sqlite::SqliteView> {
		self
			.panes
			.iter()
			.find(|v| v.id == id)
			.and_then(|v| v.body.sqlite())
	}

	/// SQLite block `id`'s view, mutably.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn sqlite_mut(&mut self, id: u64) -> Option<&mut super::sqlite::SqliteView> {
		self
			.panes
			.iter_mut()
			.find(|v| v.id == id)
			.and_then(|v| v.body.sqlite_mut())
	}

	/// Every SQLite block's view.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn sqlite_views(&mut self) -> impl Iterator<Item = &mut super::sqlite::SqliteView> {
		self.panes.iter_mut().filter_map(|v| v.body.sqlite_mut())
	}

	/// Every SQLite block's view.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn sqlite_views_ref(&self) -> impl Iterator<Item = &super::sqlite::SqliteView> {
		self.panes.iter().filter_map(|v| v.body.sqlite())
	}

	/// Notebook block `id`'s view.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub fn notebook(&self, id: u64) -> Option<&super::notebook::NotebookView> {
		self
			.panes
			.iter()
			.find(|v| v.id == id)
			.and_then(|v| v.body.notebook())
	}

	/// Notebook block `id`'s view, mutably.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub fn notebook_mut(&mut self, id: u64) -> Option<&mut super::notebook::NotebookView> {
		self
			.panes
			.iter_mut()
			.find(|v| v.id == id)
			.and_then(|v| v.body.notebook_mut())
	}

	/// Every notebook block's view.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub fn notebook_views(&mut self) -> impl Iterator<Item = &mut super::notebook::NotebookView> {
		self.panes.iter_mut().filter_map(|v| v.body.notebook_mut())
	}

	/// Every notebook block's view.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub fn notebook_views_ref(&self) -> impl Iterator<Item = &super::notebook::NotebookView> {
		self.panes.iter().filter_map(|v| v.body.notebook())
	}

	/// Board block `id`'s view.
	pub fn board(&self, id: u64) -> Option<&super::board::BoardView> {
		self
			.panes
			.iter()
			.find(|v| v.id == id)
			.and_then(|v| v.body.board())
	}

	/// Board block `id`'s view, mutably.
	pub fn board_mut(&mut self, id: u64) -> Option<&mut super::board::BoardView> {
		self
			.panes
			.iter_mut()
			.find(|v| v.id == id)
			.and_then(|v| v.body.board_mut())
	}

	/// Every board block's view.
	pub fn board_views(&mut self) -> impl Iterator<Item = &mut super::board::BoardView> {
		self.panes.iter_mut().filter_map(|v| v.body.board_mut())
	}

	/// Every board block's view.
	pub fn board_views_ref(&self) -> impl Iterator<Item = &super::board::BoardView> {
		self.panes.iter().filter_map(|v| v.body.board())
	}

	/// Profile block `id`'s view.
	pub fn profiler(&self, id: u64) -> Option<&super::profiler::ProfilerView> {
		self
			.panes
			.iter()
			.find(|v| v.id == id)
			.and_then(|v| v.body.profiler())
	}

	/// Profile block `id`'s view, mutably.
	pub fn profiler_mut(&mut self, id: u64) -> Option<&mut super::profiler::ProfilerView> {
		self
			.panes
			.iter_mut()
			.find(|v| v.id == id)
			.and_then(|v| v.body.profiler_mut())
	}

	/// Every profile block's view.
	pub fn profiler_views(&mut self) -> impl Iterator<Item = &mut super::profiler::ProfilerView> {
		self.panes.iter_mut().filter_map(|v| v.body.profiler_mut())
	}

	/// Every profile block's view.
	pub fn profiler_views_ref(&self) -> impl Iterator<Item = &super::profiler::ProfilerView> {
		self.panes.iter().filter_map(|v| v.body.profiler())
	}

	/// Pane `id`'s surface views.
	pub fn surfaces(&self, id: u64) -> Option<&super::surface::Views> {
		self.panes.iter().find(|v| v.id == id).map(|v| &v.surfaces)
	}

	/// Pane `id`'s grid with its surface views.
	pub fn surfaces_mut(&mut self, id: u64) -> Option<(&mut Grid, &mut super::surface::Views)> {
		self
			.panes
			.iter_mut()
			.find(|v| v.id == id)
			.and_then(|v| Some((v.body.grid_mut()?, &mut v.surfaces)))
	}

	/// Pane `id`'s `.tn-pane`.
	pub fn pane_root(&self, id: u64) -> Option<NodeId> {
		self.panes.iter().find(|v| v.id == id).map(|v| v.root)
	}
}

/// Mounts the stage and its empty state into the panel.
pub fn mount(app: &mut Tern) {
	let panel = app.regions.panel;
	let ui = &mut app.ui;
	let r = ui!(ui, panel =>
		<div class="tn-stage">
			<div class="tn-empty">
				<span class="tn-ring"><i:tern/></span>
				<div class="tn-empty-t">"No terminals open"</div>
				<div class="tn-empty-s">"Every tab closed. Open one to start a shell."</div>
				<button class="btn accent" on:click={|app: &mut Tern, _| { app.session.new_tab(); app.render(); }}>
					<i:plus/>"New tab"<Kbds keys={&Command::NewTab.keys()}/>
				</button>
			</div>
		</div>
	);
	app.stage.root = r.root;
}

/// Sets the grid face (`--tv-font`: the Font setting's families, then the
/// built-in ones) on the stage and the tab overview when the setting
/// changed; grids and file views measure their cells again at their next
/// fit.
fn sync_face(app: &mut Tern) {
	let typed = &app.session.settings.font_family;
	if app.stage.face.as_ref() == Some(typed) {
		return;
	}
	let css = profile::font_family(typed);
	app.stage.face = Some(typed.clone());
	for root in [app.stage.root, app.peek.root()] {
		app.ui.style(root).var("--tv-font", &css);
	}
}

/// Mounts pane `id`'s view: a terminal grid, a browser block's toolbar
/// and page area, a file block's file view or a task-manager block's table.
fn mount_pane(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("pane_mount", id).entered();
	tracing::debug!(id, "pane view opened");
	let root = app.stage.root;
	let page = app.session.pane(id).and_then(|p| p.page().cloned());
	let procs = app.session.pane(id).and_then(|p| p.procs().copied());
	let screen = app.session.pane(id).and_then(|p| p.screen().cloned());
	let git = app.session.pane(id).and_then(|p| p.git().cloned());
	let sqlite = app.session.pane(id).and_then(|p| p.sqlite().cloned());
	let notebook = app.session.pane(id).and_then(|p| p.notebook().cloned());
	let board = app.session.pane(id).and_then(|p| p.board().cloned());
	let profiled = app.session.pane(id).and_then(|p| p.profile().cloned());
	let file = app
		.session
		.pane(id)
		.and_then(|p| p.file())
		.map(|b| (b.kind, b.mode, b.glyph().icon()));
	let rendered = app.session.settings.files.markdown_rendered;
	let waker = stencil_editor::EditorHost::waker(app);
	let ui = &mut app.ui;
	let r = ui!(ui, root =>
		<section class="tn-pane off" aria-label="Shell block">
			<header ref=bar class="tn-head"
				on:dblclick={move |app: &mut Tern, _| head_double_click(app, id)}
				on:pointerdown={move |app: &mut Tern, ev| head_press(app, id, ev)}>
				<span ref=glyph class="tn-glyph" aria-hidden="true"><i:terminal/></span>
				<span ref=status class="tn-st"/>
				<span ref=title class="tn-title"/>
				<span ref=cwd class="tn-cwd"/>
				<span ref=git class="tn-git" style="display:none"/>
				<span class="tn-sp"/>
				<span ref=size class="tn-size"/>
				<button class="icon-btn tn-hb tn-split" title={Command::SplitRight.title()} aria-label="Split right"
					on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
					on:click={move |app: &mut Tern, _| { app.session.focus(id); Command::SplitRight.run(app); }}><i:split/></button>
				<button class="icon-btn tn-hb tn-split" title={Command::SplitDown.title()} aria-label="Split down"
					on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
					on:click={move |app: &mut Tern, _| { app.session.focus(id); Command::SplitDown.run(app); }}><i:split-down/></button>
				<button ref=pipb class="icon-btn tn-hb tn-pipb" title={Command::Pip.title()} aria-label="Picture in picture"
					data-tip-side="above"
					on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
					on:click={move |app: &mut Tern, _| { app.session.focus(id); Command::Pip.run(app); }}><i:pip/></button>
				<button ref=zoom class="icon-btn tn-hb tn-zoomb" title={Command::Zoom.title()} aria-label="Zoom block"
					data-tip-side="above"
					on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
					on:click={move |app: &mut Tern, _| { app.session.focus(id); Command::Zoom.run(app); }}><i:expand/></button>
				<button class="icon-btn tn-hb" title={Command::ClosePane.title()} aria-label="Close block"
					on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
					on:click={move |app: &mut Tern, _| { super::guard::close(app, super::guard::Target::Pane(id)); }}><i:x/></button>
			</header>
			<div ref=body class="tn-body"/>
		</section>
	);
	// Retained tabs need no descendant style work until they are shown.
	ui.set_hidden_styles(r.root, HiddenStyles::Deferred);
	// The grid (or page, or file) first: the card and the veil stack over
	// it.
	let body = if let Some(page) = page {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_icons::Icon::Globe, ui, r.glyph);
		ui.add_class(r.root, "web");
		BodyView::Web(Box::new(super::browser::mount(ui, r.body, id, page)))
	} else if let Some((kind, mode, icon)) = file {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(icon, ui, r.glyph);
		ui.add_class(r.root, "file");
		BodyView::File(Box::new(FileView::mount(ui, r.body, id, kind, mode, rendered, waker)))
	} else if let Some(block) = procs {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_icons::Icon::Activity, ui, r.glyph);
		ui.add_class(r.root, "procs");
		BodyView::Procs(Box::new(super::procs::mount(ui, r.body, id, block)))
	} else if let Some(block) = screen {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_icons::Icon::Monitor, ui, r.glyph);
		ui.add_class(r.root, "screen");
		BodyView::Screen(Box::new(super::screen::mount(ui, r.body, id, &block)))
	} else if let Some(block) = git {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_icons::Icon::Branch, ui, r.glyph);
		ui.add_class(r.root, "git");
		mount_git(ui, r.body, id, block)
	} else if let Some(block) = sqlite {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_icons::Icon::Database, ui, r.glyph);
		ui.add_class(r.root, "sqlite");
		#[cfg(not(target_arch = "wasm32"))]
		{
			// A block like any other: its toolbar (location, area switch,
			// actions) is the top row of its body, as a git or file
			// block's; the pane header follows Preferences › Panes.
			BodyView::Sqlite(Box::new(super::sqlite::mount(ui, r.body, id, &block)))
		}
		#[cfg(target_arch = "wasm32")]
		{
			let _ = block;
			let note = ui!(ui, r.body =>
				<div class="tn-sql noted"><div class="sq-state"><div class="sq-card">
					<span class="sq-ring"><i:database/></span>
					<div class="sq-card-t">"Databases open in the desktop app"</div>
					<div class="sq-card-s">"This window can't reach the database's file."</div>
				</div></div></div>
			);
			BodyView::Sqlite(note.root)
		}
	} else if let Some(block) = notebook {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_icons::Icon::AppPython, ui, r.glyph);
		ui.add_class(r.root, "notebook");
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		{
			BodyView::Notebook(Box::new(super::notebook::mount(ui, r.body, id, &block)))
		}
		#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
		{
			let _ = block;
			let note = ui!(ui, r.body =>
				<div class="tn-nb noted"><div class="nb-state"><div class="nb-card">
					<span class="nb-ring"><i:app-python/></span>
					<div class="nb-card-t">"Notebooks run in the desktop app"</div>
					<div class="nb-card-s">"This window can't start a Python kernel."</div>
				</div></div></div>
			);
			BodyView::Notebook(note.root)
		}
	} else if let Some(block) = board {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_icons::Icon::Kanban, ui, r.glyph);
		ui.add_class(r.root, "board");
		BodyView::Board(Box::new(super::board::mount(ui, r.body, id, &block)))
	} else if let Some(block) = profiled {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_icons::Icon::Flame, ui, r.glyph);
		ui.add_class(r.root, "profile");
		BodyView::Profile(Box::new(super::profiler::mount(ui, r.body, id, &block)))
	} else {
		let mut grid = Grid::mount(ui, r.body, id);
		grid.set_options(ui, profile::GRID);
		super::termlinks::attach(ui, r.body, id);
		// The edge glow while an agent works on Carly's prompt
		// ([`Pane::carly_working`]).
		ui!(ui, r.body =>
			<div class="tn-glow" aria-hidden="true">
				<div class="tn-glow-bloom"><div class="tn-glow-band"/></div>
				<div class="tn-glow-ring"/>
			</div>
		);
		BodyView::Grid(Box::new(grid))
	};
	let card = ui!(ui, r.body => <div class="tn-card-host"/>).root;
	ui!(ui, r.body => <div class="tn-veil"/>);
	// In the body, so the bar spans and clips to the content's rounded box
	// in every layout.
	let progress = ui!(ui, r.body => <div class="tn-prog"/>).root;
	// Whatever happens in the body makes this the focused pane, whichever
	// block it shows: a press (in the capture phase, so no handler in the
	// block can keep it), keyboard focus moving in, or a web view in it
	// taking focus (a click into a page, which the native view keeps from
	// the document).
	ui.on_capture(r.body, EventKind::PointerDown, move |app: &mut Tern, _| {
		menus::close(app);
		claim(app, id);
	});
	// Only focus still there claims: a FocusIn queued before a later focus
	// change (stage::sync following the session) would claim back a pane
	// focus already left, and the two would trade focus forever.
	ui.on_capture(r.body, EventKind::FocusIn, move |app: &mut Tern, ev| {
		if app.ui.focused() == Some(ev.target) {
			claim(app, id);
		}
	});
	ui.on_capture(r.body, EventKind::WebView, move |app: &mut Tern, ev| {
		if matches!(ev.web, Some(WebEvent::Focus(true))) {
			claim(app, id);
		}
	});
	if matches!(body, BodyView::Procs(_) | BodyView::Screen(_)) {
		ui.on(r.body, EventKind::PointerDown, move |app: &mut Tern, ev| {
			procs_press(app, id, ev);
		});
	}
	super::files::drag::attach_pane_body(ui, r.body, id);
	super::panedrag::attach_pane(ui, r.root, id);
	super::pip::attach(ui, r.root, id);
	app.stage.panes.push(PaneView {
		id,
		root: r.root,
		bar: r.bar,
		glyph: r.glyph,
		pipb: r.pipb,
		title: r.title,
		cwd: r.cwd,
		git: super::place::GitPart::mount(ui, r.git),
		status: r.status,
		size: r.size,
		zoom: r.zoom,
		progress,
		card,
		inner: r.body,
		body,
		surfaces: super::surface::Views::default(),
		bells: 0,
		ripple: None,
		head: None,
		shown: None,
		prog: None,
	});
}

/// Mounts git block `id`'s view into its pane `body`.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
fn mount_git(
	ui: &mut stencil_ui::Ui<Tern>,
	body: NodeId,
	id: u64,
	block: crate::session::GitBlock,
) -> BodyView {
	BodyView::Git(Box::new(super::git::mount_block(ui, body, id, block.root)))
}

/// A git block where no git runs (a browser tab, iOS): a card naming the
/// repository.
#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
fn mount_git(
	ui: &mut stencil_ui::Ui<Tern>,
	body: NodeId,
	_id: u64,
	block: crate::session::GitBlock,
) -> BodyView {
	let path = block.root.display().to_string();
	ui!(ui, body =>
		<div class="tn-git-away">
			<div class="tn-git-away-t">"Git blocks show in Tern on the desktop"</div>
			<div class="tn-git-away-s">{path}</div>
		</div>
	);
	BodyView::Git
}

/// A double click on a pane header: pins a preview file block, else zooms
/// the pane.
fn head_double_click(app: &mut Tern, id: u64) {
	// A PiP's strip: its own double-click (focus, expand) runs on its card.
	if app.session.is_pip(id) {
		return;
	}
	app.session.focus(id);
	let preview = app
		.session
		.pane(id)
		.and_then(|p| p.file())
		.is_some_and(|b| b.preview);
	if preview {
		app.session.pin(id);
	} else {
		app.session.toggle_zoom();
	}
	app.render();
}

/// Pane `id` becomes the focused pane: something happened in its body
/// ([`mount_pane`]'s listeners).
fn claim(app: &mut Tern, id: u64) {
	if app.session.focus_id() != Some(id) {
		app.session.focus(id);
		app.render();
	}
}

/// A press on a task-manager or screen block's body: the secondary button
/// opens the pane menu there, as on a terminal grid. A process row's press
/// opens the row menu and stops before reaching it, as does a press a screen
/// sends to its host; the filter field keeps the press.
fn procs_press(app: &mut Tern, id: u64, ev: &mut Event) {
	let secondary = ev.button == stencil_ui::PointerButton::Secondary
		|| (cfg!(target_os = "macos") && ev.mods.ctrl);
	if !secondary || app.ui.closest(ev.target, "input").is_some() {
		return;
	}
	ev.prevent();
	ev.stop();
	menus::pane_menu(app, id, GridMenu { x: ev.x, y: ev.y, ..GridMenu::default() });
}

/// A press on a pane header: focus, or its menu on the secondary button.
fn head_press(app: &mut Tern, id: u64, ev: &mut Event) {
	if app.session.is_pip(id) {
		super::pip::press(app, id, ev, true);
		return;
	}
	let secondary = ev.button == stencil_ui::PointerButton::Secondary
		|| (cfg!(target_os = "macos") && ev.mods.ctrl);
	super::panedrag::arm(app, id, ev);
	app.session.focus(id);
	app.render();
	if secondary {
		let selected = app
			.session
			.pane(id)
			.and_then(|p| p.term.as_ref())
			.and_then(|t| t.screen().selection_text())
			.is_some_and(|t| !t.is_empty());
		ev.stop();
		let menu = GridMenu { x: ev.x, y: ev.y, selected, ..GridMenu::default() };
		menus::pane_menu(app, id, menu);
	}
}

/// Syncs panes, layout, dividers, headers, cards and grids with the
/// session, and gives the focused pane keyboard focus.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("stage_sync").entered();
	sync_face(app);
	app.session.fit(floor(app));
	// The headers' git parts: read the directories now on screen.
	app.session.watch_git();
	let alive: Vec<u64> = app.session.panes.iter().map(|p| p.id).collect();
	let tab = app.session.tab().cloned();
	let (rects, dividers) = match &tab {
		Some(t) if t.zoomed => (vec![(t.zoom_target(), Rect::FULL)], Vec::new()),
		Some(t) => t.root.layout(Rect::FULL),
		None => (Vec::new(), Vec::new()),
	};
	// PiPs: which tree panes popped out, which PiPs docked (their entrance
	// is the PiP view's, from where they floated).
	let before: Vec<(u64, Rect)> = app
		.stage
		.laid
		.as_ref()
		.map(|l| l.panes.clone())
		.unwrap_or_default();
	super::pip::note_popped(app, &before);
	let docked = super::pip::docked(app);
	let laid = tab.as_ref().map(|t| Laid {
		tab:      t.id,
		zoomed:   t.zoomed,
		panes:    rects.clone(),
		dividers: dividers
			.iter()
			.map(|d| (d.split, d.axis, d.at(t.root.ratio(d.split).unwrap_or(0.5))))
			.collect(),
	});
	// A new arrangement: the one under way lands at once, and the change
	// animates when it rearranges the same tab.
	let mut paths: Vec<(u64, Path)> = Vec::new();
	let mut exits: Vec<(u64, Path)> = Vec::new();
	let mut seams: Vec<Seam> = Vec::new();
	let mut ms = MOVE_MS;
	if laid != app.stage.laid {
		end_motion(app);
		end_seams(app);
		let before = app.stage.laid.take();
		if let (Some(old), Some(new)) = (&before, &laid)
			&& old.tab == new.tab
			&& app.stage.drag.is_none()
			&& !app.ui.reduced_motion
		{
			// Zooming: the zoomed pane's place in the split, and which way.
			let zoom = (old.zoomed != new.zoomed)
				.then(|| {
					let (multi, single) = if new.zoomed { (old, new) } else { (new, old) };
					let focus = single.panes.first()?.0;
					multi
						.panes
						.iter()
						.find(|(id, _)| *id == focus)
						.map(|&(_, r)| (r, new.zoomed))
				})
				.flatten();
			(paths, exits, seams) = plan(&old.panes, &new.panes, &alive, zoom);
			paths.retain(|(id, _)| !docked.contains(id));
			seams.retain(|s| !docked.contains(&s.kept) && !docked.contains(&s.moved));
			ms = if old.zoomed != new.zoomed {
				ZOOM_MS
			} else if old.panes.len() != new.panes.len() {
				SPLIT_MS
			} else {
				MOVE_MS
			};
		}
		app.stage.laid.clone_from(&laid);
		if !paths.is_empty() || !exits.is_empty() {
			app.stage.motion = Some(Motion {
				held: paths
					.iter()
					.filter_map(|(id, p)| match p.how {
						How::Reveal { layout, .. } if layout != p.to => Some((*id, layout)),
						_ => None,
					})
					.collect(),
				..Motion::default()
			});
		}
	}
	let ui = &mut app.ui;
	let mut ghosts = Vec::new();
	app.stage.panes.retain(|v| {
		let keep = alive.contains(&v.id);
		if !keep {
			// A closed pane's last frame stays to slide out.
			tracing::debug!(id = v.id, "pane view closed");
			if let Some(screen) = v.body.screen() {
				screen.release(ui);
			}
			if exits.iter().any(|(id, _)| *id == v.id) {
				ghosts.push((v.id, v.root));
			} else {
				ui.remove(v.root);
			}
		}
		keep
	});
	for id in alive {
		if app.stage.pane_root(id).is_none() {
			mount_pane(app, id);
		}
	}
	let empty = tab.is_none();
	app.ui.toggle_class(app.stage.root, "empty", empty);
	let visible = tab.as_ref().map(|t| t.laid()).unwrap_or_default();
	// `multi` and `lone` go on the panes shown (and the closed ones sliding
	// out), not the stage: a class on the stage would restyle every hidden
	// tab's panes whenever a split comes or goes.
	let multi = visible.len() > 1;
	// A focused PiP veils the tree under it, split or not.
	let pip_focused = tab.as_ref().is_some_and(|t| t.pip(t.focus).is_some());
	super::pip::plan(app);
	// A tab of one pane: its pill names it, so the header drops the title.
	let lone = tab.as_ref().is_some_and(|t| t.root.leaves().len() == 1);
	for &(_, root) in &ghosts {
		app.ui.toggle_class(root, "multi", multi);
		app.ui.toggle_class(root, "lone", lone);
	}
	let focus = tab.as_ref().map(|t| t.focus);
	let zoomed = tab.as_ref().is_some_and(|t| t.zoomed);
	hand_off_focus(app, tab.as_ref().map(|t| (t.id, t.focus)), &rects);
	sync_dividers(app, &dividers, tab.as_ref().map(|t| &t.root));
	let held = app
		.stage
		.motion
		.as_ref()
		.map(|m| m.held.clone())
		.unwrap_or_default();
	let font = app.session.settings.font_size;
	let settings = &app.session.settings;
	let grid_options = Options {
		smooth_scroll: settings.smooth_scroll,
		option_as_alt: settings.option_as_alt.alt(),
		keyboard: settings.keyboard(),
		..profile::GRID
	};
	let studio = app.session.settings.layout == crate::settings::Layout::Studio;
	// Whether a tree pane wears its header (Preferences › Panes).
	let headed = app.session.settings.pane_headers.shows(multi);
	let shown = super::surface::Cx::of(app, true);
	let mut unfloated = Vec::new();
	let Tern { ui, session, stage, pip, .. } = app;
	for view in &mut stage.panes {
		// A pane on its way out of sight (zooming in) shows until the
		// motion ends.
		let me = view.id;
		let session_pip = session.is_pip(me);
		let floating = session_pip || pip.shows(me);
		let placed =
			move |list: &[(u64, Rect)]| list.iter().find(|(id, _)| *id == me).map(|(_, r)| *r);
		let rect = if floating {
			pip.shows(me).then_some(Rect::FULL)
		} else {
			placed(&rects).or_else(|| placed(&held))
		};
		ui.toggle_class(view.root, "off", rect.is_none());
		let Some(r) = rect else {
			if let Some(term) = session.pane_mut(view.id).and_then(|p| p.term.as_mut()) {
				super::surface::hide(&mut view.surfaces, term);
			}
			continue;
		};
		let on = focus == Some(view.id);
		ui.toggle_class(view.root, "on", on);
		if floating {
			// Its box, classes and motion are the PiP view's.
			ui.toggle_class(view.root, "dim", false);
			ui.toggle_class(view.root, "multi", false);
			ui.toggle_class(view.root, "lone", false);
		} else {
			if ui.has_class(view.root, "pip") {
				unfloated.push((view.root, view.id));
			}
			let (x, y, w, h) = (r.x * 100.0, r.y * 100.0, r.w * 100.0, r.h * 100.0);
			ui.set_style(
				view.root,
				InlineStyle::new()
					.with(Property::Left, Length::Percent(x))
					.with(Property::Top, Length::Percent(y))
					.with(Property::Width, Length::Percent(w))
					.with(Property::Height, Length::Percent(h)),
			);
			ui.toggle_class(view.root, "dim", (multi || pip_focused) && !on);
			ui.toggle_class(view.root, "multi", multi);
			ui.toggle_class(view.root, "lone", lone);
		}
		let git = session.git_of(view.id).cloned();
		let Some(pane) = session.pane_mut(view.id) else {
			continue;
		};
		ui.toggle_class(view.root, "headed", !floating && headed);
		if let (Some(web_view), Some(web)) = (view.body.web_mut(), pane.page()) {
			web_view.show(ui, web);
		}
		// An exited program's transcript draws once more, its surfaces
		// closed. The grid fits its element once the frame is laid out
		// ([`fit`]).
		if let Some(grid) = view.body.grid_mut() {
			grid.set_options(ui, grid_options);
			grid.set_font(ui, font);
			let caption = pane.label();
			let me = super::surface::PaneCx { id: view.id, focused: on, caption: &caption };
			if let Some(term) = pane.term.as_mut().or(pane.ended.as_mut()) {
				super::surface::sync(ui, grid, &mut view.surfaces, term, &me, &shown);
			}
		}
		let float = session_pip.then_some(pip.expanded_is(me));
		sync_head(ui, view, pane, git, zoomed && on && !session_pip, lone, studio, float);
		sync_card(ui, view, pane);
		// A program drawing a live surface shows its own progress (omp's
		// composer takes the live tint): the bar steps aside.
		let own = pane
			.term
			.as_ref()
			.is_some_and(|t| view.surfaces.live(t).is_some());
		sync_progress(ui, view, pane.progress.filter(|_| !own));
		ui.toggle_class(view.root, "working", pane.carly_working());
		if pane.bells > view.bells {
			view.bells = pane.bells;
			let cursor = pane
				.term
				.as_ref()
				.and_then(|t| t.screen().cursor())
				.and_then(|(row, col)| view.body.grid()?.cell_rect(ui, row, col, 1))
				.map(|c| (c.x + c.w / 2.0, c.y + c.h / 2.0));
			ripple(ui, view, Ripple::Bell, cursor);
		}
	}
	super::file::sync(app);
	super::procs::sync(app);
	super::screen::sync(app);
	#[cfg(not(target_arch = "wasm32"))]
	super::sqlite::sync(app);
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	super::notebook::sync(app);
	super::board::sync(app);
	super::profiler::sync(app);
	super::termlinks::sync(app);
	for (root, id) in unfloated {
		super::pip::unfloat(app, root, id);
	}
	if !paths.is_empty() || !ghosts.is_empty() {
		start_motion(app, &paths, &exits, &ghosts, &seams, ms);
	}
	super::pip::sync(app, (!paths.is_empty()).then_some(ms));
	focus_grid(app);
}

/// Passes the focus stripe along when focus moves between two panes of the
/// split on screen (`now`: the tab and its focused pane): the old pane's
/// stripe drains toward the new pane as the new one's fills in from the
/// old one's side (`.was` on the old pane, `go-l`/`go-r`/`go-c` on both,
/// stage.css). A move mostly up or down shrinks the old stripe to its
/// middle as the new one grows from its own.
fn hand_off_focus(app: &mut Tern, now: Option<(u64, u64)>, rects: &[(u64, Rect)]) {
	let was = std::mem::replace(&mut app.stage.focus, now);
	let (Some((tab_was, from)), Some((tab, to))) = (was, now) else {
		return;
	};
	if tab != tab_was || from == to || app.ui.reduced_motion {
		return;
	}
	let at = |id: u64| rects.iter().find(|(p, _)| *p == id).map(|&(_, r)| r);
	let (Some(a), Some(b)) = (at(from), at(to)) else {
		return;
	};
	let (Some(old), Some(new)) = (app.stage.pane_root(from), app.stage.pane_root(to)) else {
		return;
	};
	let dx = (b.x + b.w / 2.0) - (a.x + a.w / 2.0);
	let dy = (b.y + b.h / 2.0) - (a.y + a.h / 2.0);
	let go = if dx.abs() <= dy.abs() {
		"go-c"
	} else if dx > 0.0 {
		"go-r"
	} else {
		"go-l"
	};
	for view in &app.stage.panes {
		for class in HANDOFF {
			app.ui.remove_class(view.root, class);
		}
	}
	app.ui.add_class(old, "was");
	app.ui.add_class(old, go);
	app.ui.add_class(new, go);
	app.stage.handoffs += 1;
	let handoff = app.stage.handoffs;
	app.ui.after(HANDOFF_MS, move |app: &mut Tern| {
		if app.stage.handoffs == handoff {
			for root in [old, new] {
				for class in HANDOFF {
					app.ui.remove_class(root, class);
				}
			}
		}
	});
}

/// How each pane of a tab rearranged from `old` to `new` gets there
/// (`alive`: every open pane): the panes that moved or resized, new panes
/// from the edge of the pane they split, closed panes toward the edge of
/// the pane taking their space over. `zoom`: the zoomed pane's place in
/// the split and whether it zooms in; its siblings are pushed off the
/// edges as it grows (drawn from where they are, at their own size) and
/// come back the same way. The [`Seam`]s pair each new pane with the pane
/// it split, and each closed pane with the neighbor taking its place.
///
/// A pane's content keeps to its moving top-left corner (terminal text
/// is anchored there). One that only grows or moves is laid out at its new
/// place at once, so its grid resizes once, when the motion starts; one
/// that shrinks along either axis travels
/// [`How::Live`], its grid following its box frame by frame.
fn plan(
	old: &[(u64, Rect)],
	new: &[(u64, Rect)],
	alive: &[u64],
	zoom: Option<(Rect, bool)>,
) -> (Paths, Paths, Vec<Seam>) {
	let near = |a: f32, b: f32| (a - b).abs() < EDGE_EPS;
	let same =
		|a: Rect, b: Rect| near(a.x, b.x) && near(a.y, b.y) && near(a.w, b.w) && near(a.h, b.h);
	let inside = |a: Rect, b: Rect| {
		a.x >= b.x - EDGE_EPS
			&& a.y >= b.y - EDGE_EPS
			&& a.x + a.w <= b.x + b.w + EDGE_EPS
			&& a.y + a.h <= b.y + b.h + EDGE_EPS
	};
	// The edge of `r` a new pane grows out of (`r` split into `n` and a
	// neighbor), or a closed pane `n` collapses into: `start` picks the
	// left/top edge. `None` when `n` isn't a side of `r`.
	let edge = |n: Rect, r: Rect| -> Option<(Rect, (Pin, Pin))> {
		if near(n.h, r.h) && n.w < r.w - EDGE_EPS {
			if near(n.x + n.w, r.x + r.w) {
				return Some((Rect { x: r.x + r.w, y: n.y, w: 0.0, h: n.h }, (Pin::Start, Pin::Start)));
			}
			if near(n.x, r.x) {
				return Some((Rect { x: r.x, y: n.y, w: 0.0, h: n.h }, (Pin::End, Pin::Start)));
			}
		}
		if near(n.w, r.w) && n.h < r.h - EDGE_EPS {
			if near(n.y + n.h, r.y + r.h) {
				return Some((Rect { x: n.x, y: r.y + r.h, w: n.w, h: 0.0 }, (Pin::Start, Pin::Start)));
			}
			if near(n.y, r.y) {
				return Some((Rect { x: n.x, y: r.y, w: n.w, h: 0.0 }, (Pin::Start, Pin::End)));
			}
		}
		None
	};
	let mut paths = Vec::new();
	let mut seams = Vec::new();
	// Zoom: the siblings, where they'd be with the zoomed pane's place
	// stretched over the whole tab, kept flush against it (pinned to the
	// edge that faces it).
	if let Some((f, zooming_in)) = zoom {
		let multi = if zooming_in { old } else { new };
		for &(id, s) in multi.iter().filter(|&&(_, s)| !same(s, f)) {
			let away = Rect { x: (s.x - f.x) / f.w, y: (s.y - f.y) / f.h, w: s.w / f.w, h: s.h / f.h };
			let facing = |before: bool| if before { Pin::End } else { Pin::Start };
			let pin = (facing(s.x + s.w <= f.x + EDGE_EPS), facing(s.y + s.h <= f.y + EDGE_EPS));
			let (from, to) = if zooming_in { (s, away) } else { (away, s) };
			paths.push((id, Path { from, to, how: How::Reveal { layout: s, pin } }));
		}
	}
	for &(id, to) in new {
		if paths.iter().any(|(p, _)| *p == id) {
			continue;
		}
		let path = if let Some(&(_, from)) = old.iter().find(|(o, _)| *o == id) {
			if same(from, to) {
				continue;
			}
			let shrinks = from.w > to.w + EDGE_EPS || from.h > to.h + EDGE_EPS;
			let how = if shrinks {
				How::Live
			} else {
				How::Reveal { layout: to, pin: (Pin::Start, Pin::Start) }
			};
			Path { from, to, how }
		} else {
			// A new pane rides in from the edge of the pane it split.
			let source = old
				.iter()
				.filter(|&&(_, r)| inside(to, r))
				.find_map(|&(split, r)| edge(to, r).map(|e| (split, e)));
			let Some((split, (from, pin))) = source else {
				continue;
			};
			if new.iter().any(|&(n, _)| n == split) {
				seams.push(Seam { kept: split, moved: id, fuses: false });
			}
			Path { from, to, how: How::Reveal { layout: to, pin } }
		};
		paths.push((id, path));
	}
	let mut exits = Vec::new();
	for &(id, from) in old {
		if alive.contains(&id) || paths.iter().any(|(p, _)| *p == id) {
			continue;
		}
		// The neighbor that takes the space over grows away from the
		// edge the closed pane leaves by.
		let exit = new
			.iter()
			.filter(|&&(_, r)| inside(from, r))
			.find_map(|&(kept, r)| edge(from, r).map(|e| (kept, e)));
		if let Some((kept, (to, pin))) = exit {
			exits.push((id, Path { from, to, how: How::Reveal { layout: from, pin } }));
			seams.push(Seam { kept, moved: id, fuses: true });
		}
	}
	(paths, exits, seams)
}

/// Starts a rearrangement taking `ms`: every pane on its [`Path`], the
/// closed panes' `ghosts` sliding out, the dividers traveling with the
/// panes after them and the split `seams` pinching apart; [`end_motion`]
/// when it ends.
fn start_motion(
	app: &mut Tern,
	paths: &[(u64, Path)],
	exits: &[(u64, Path)],
	ghosts: &[(u64, NodeId)],
	seams: &[Seam],
	ms: f64,
) {
	let [w, h] = {
		app.ui.flush();
		app.ui.box_size(app.stage.root)
	};
	if w <= 0.0 || h <= 0.0 {
		end_motion(app);
		return;
	}
	let t = timing(ms, OUT, Fill::Forwards);
	// Measured while every pane (and ghost) still sits where it is laid out.
	open_seams(app, seams, paths, exits, ghosts, [w, h], t);
	let px = |r: Rect| gfx::Rect::new(r.x * w, r.y * h, r.w * w, r.h * h);
	let go = |ui: &mut stencil_ui::Ui<Tern>, root: NodeId, p: &Path| match p.how {
		How::Live => travel(ui, root, p.from, p.to, t),
		How::Reveal { layout, pin } => {
			reveal(ui, root, px(layout), px(p.from), px(p.to), pin, 0.0, t)
		},
	};
	let mut anims = Vec::new();
	for (id, p) in paths {
		if let Some(root) = app.stage.pane_root(*id) {
			anims.push(go(&mut app.ui, root, p));
		}
	}
	let mut gone = Vec::new();
	for &(id, root) in ghosts {
		if let Some((_, p)) = exits.iter().find(|(e, _)| *e == id) {
			app.ui.add_class(root, "leaving");
			anims.push(go(&mut app.ui, root, p));
			gone.push(root);
		}
	}
	// A divider sits on the leading edge of the pane after it: it starts
	// where that pane's rectangle starts.
	let laid = app.stage.laid.clone().unwrap_or_default();
	for &(split, axis, at) in &laid.dividers {
		let Some(&(_, node)) = app.stage.dividers.iter().find(|(s, _)| *s == split) else {
			continue;
		};
		let after = paths.iter().find(|(_, p)| match axis {
			Axis::Row => (p.to.x - at).abs() < EDGE_EPS,
			Axis::Column => (p.to.y - at).abs() < EDGE_EPS,
		});
		let Some((_, p)) = after else {
			continue;
		};
		let (dx, dy) = match axis {
			Axis::Row => ((p.from.x - at) * w, 0.0),
			Axis::Column => (0.0, (p.from.y - at) * h),
		};
		let to = gfx::Rect::new(0.0, 0.0, 1.0, 1.0);
		let from = gfx::Rect::new(dx, dy, 1.0, 1.0);
		if let Some(anim) = flip(&mut app.ui, node, from, to, 1.0, t) {
			anims.push(anim);
		}
	}
	let timer = app.ui.after(ms, |app: &mut Tern| {
		end_motion(app);
		app.render();
	});
	let motion = app.stage.motion.get_or_insert_with(Motion::default);
	motion.anims = anims;
	motion.ghosts = gone;
	motion.timer = Some(timer);
}

/// Grows the panes on screen out of the stage's old box `was` (viewport
/// px) into the larger one it now has, over `ms`.
///
/// The Files pane gave its room back. As under a closed neighbor, each
/// pane is laid out at its new size at once (one resize) and uncovered
/// from where it stood, its content riding the moving edge; the dividers
/// travel with them. A rearrangement under way lands first; [`end_motion`]
/// lands this one.
pub fn grow_from(app: &mut Tern, was: gfx::Rect, ms: f64) {
	end_motion(app);
	end_seams(app);
	let now = app.ui.rect(app.stage.root);
	let Some(laid) = &app.stage.laid else {
		return;
	};
	if app.ui.reduced_motion || was == now || now.w <= 0.0 || now.h <= 0.0 {
		return;
	}
	// Where each pane stood, in fractions of the stage now.
	let (sx, sy) = (was.w / now.w, was.h / now.h);
	let (dx, dy) = ((was.x - now.x) / now.w, (was.y - now.y) / now.h);
	let before = |r: Rect| Rect { x: dx + r.x * sx, y: dy + r.y * sy, w: r.w * sx, h: r.h * sy };
	let paths: Paths = laid
		.panes
		.iter()
		.map(|&(id, to)| {
			let how = How::Reveal { layout: to, pin: (Pin::Start, Pin::Start) };
			(id, Path { from: before(to), to, how })
		})
		.collect();
	start_motion(app, &paths, &[], &[], &[], ms);
}

/// Where two cards face each other across a gap, in stage px.
#[derive(Clone, Copy, Debug)]
struct Gap {
	/// The cards sit side by side (the gap runs down), else stacked.
	across: bool,
	/// Where the gap starts along the axis it crosses.
	at:     f32,
	/// How wide it is.
	width:  f32,
	/// Where the cards start facing each other along the gap.
	from:   f32,
	/// How long they face each other.
	len:    f32,
}

/// The side classes of a card facing a seam (stage.css), by whether the
/// cards sit side by side and whether the card comes first.
const fn seam_side(across: bool, first: bool) -> &'static str {
	match (across, first) {
		(true, true) => "seam-r",
		(true, false) => "seam-l",
		(false, true) => "seam-b",
		(false, false) => "seam-t",
	}
}

impl Gap {
	/// The gap between cards `a` and `b`; `None` when they touch (a
	/// flush layout) or don't face each other.
	fn between(a: gfx::Rect, b: gfx::Rect) -> Option<Self> {
		let across = a.y < b.y + b.h && b.y < a.y + a.h;
		let (pos, size, cross, extent) = if across {
			((a.x, b.x), (a.w, b.w), (a.y, b.y), (a.h, b.h))
		} else {
			((a.y, b.y), (a.h, b.h), (a.x, b.x), (a.w, b.w))
		};
		let at = if pos.0 < pos.1 {
			pos.0 + size.0
		} else {
			pos.1 + size.1
		};
		let gap = pos.0.max(pos.1) - at;
		let from = cross.0.max(cross.1);
		let len = (cross.0 + extent.0).min(cross.1 + extent.1) - from;
		(gap >= 1.0 && len > 0.0).then_some(Self { across, at, width: gap, from, len })
	}
}

/// The card of the pane at `root` (its body `body`) in viewport px: the
/// body, with the header over it where the islands density draws them as
/// one card (style.css).
fn card(ui: &mut stencil_ui::Ui<Tern>, root: NodeId, body: NodeId, islands: bool) -> gfx::Rect {
	let body = ui.rect(body);
	if !islands {
		return body;
	}
	let pane = ui.rect(root);
	let top = pane.y + (body.x - pane.x);
	gfx::Rect::new(body.x, top, body.w, body.y + body.h - top)
}

/// `r`'s leading or trailing edge along the axis a gap crosses (`across`:
/// x, else y).
fn edge_of(r: Rect, across: bool, leading: bool) -> f32 {
	let (at, size) = if across { (r.x, r.w) } else { (r.y, r.h) };
	if leading { at } else { at + size }
}

/// A seam ready to open ([`open_seams`]).
struct Cut {
	/// Where its bridge is laid out.
	gap:   Gap,
	/// Where the bridge rides along the axis the gap crosses: from, to
	/// (stage px), on the panes' timing.
	ride:  (f32, f32),
	/// The panes and sides whose facing corners it squares (`seam-*`).
	sides: Vec<(NodeId, &'static str)>,
	/// The bridge's own keyframes and their duration (ms).
	keys:  (Vec<KeyframeSpec>, f64),
}

/// Opens `seams`' `.tn-seam` bridges ([`Seam`]), each filling the gap
/// between its two cards where they face and riding the moving edge on
/// `t` (over the stage's `[w, h]`; the panes' `paths`, the closed panes'
/// `exits` and their `ghosts`). A split's cards ride out with their facing
/// corners square and pinch apart as they round ([`pinch_frames`]); a
/// closed pane's ghost squares its facing corners against its neighbor's
/// moving edge (already a straight cut) and the bridge fades as the ghost
/// runs out. Cards that touch get none.
fn open_seams(
	app: &mut Tern,
	seams: &[Seam],
	paths: &[(u64, Path)],
	exits: &[(u64, Path)],
	ghosts: &[(u64, NodeId)],
	[w, h]: [f32; 2],
	t: Timing,
) {
	let Tern { ui, stage, .. } = app;
	let islands = ui.has_class(ui.root(), "dense-islands");
	let origin = ui.rect(stage.root);
	let local = |r: gfx::Rect| gfx::Rect::new(r.x - origin.x, r.y - origin.y, r.w, r.h);
	let scale = |across: bool| if across { w } else { h };
	let path = |of: &[(u64, Path)], id: u64| of.iter().find(|(p, _)| *p == id).map(|&(_, p)| p);
	// A split: the cards at their new places, the bridge riding in with
	// the new pane's facing edge.
	let part = |ui: &mut stencil_ui::Ui<Tern>, seam: &Seam| -> Option<Cut> {
		let view = |id: u64| stage.panes.iter().find(|v| v.id == id);
		let (kept, new) = (view(seam.kept)?, view(seam.moved)?);
		let a = local(card(ui, kept.root, kept.inner, islands));
		let b = local(card(ui, new.root, new.inner, islands));
		let gap = Gap::between(a, b)?;
		let p = path(paths, seam.moved)?;
		let after = if gap.across { b.x > a.x } else { b.y > a.y };
		let moved = edge_of(p.to, gap.across, after) - edge_of(p.from, gap.across, after);
		let shift = moved * scale(gap.across);
		Some(Cut {
			gap,
			ride: (gap.at - shift, gap.at),
			sides: vec![
				(kept.root, seam_side(gap.across, after)),
				(new.root, seam_side(gap.across, !after)),
			],
			keys: pinch_frames(f64::from(gap.width), f64::from(gap.len), gap.across),
		})
	};
	// A close: the ghost where it was; the gap is its own padding between
	// its card and its neighbor's edge, which rides out with its own.
	let fuse = |ui: &mut stencil_ui::Ui<Tern>, seam: &Seam| -> Option<Cut> {
		let root = ghosts.iter().find(|(id, _)| *id == seam.moved)?.1;
		let body = ui
			.children(root)
			.iter()
			.copied()
			.find(|&c| ui.has_class(c, "tn-body"))?;
		let pane = local(ui.rect(root));
		let c = local(card(ui, root, body, islands));
		let p = path(exits, seam.moved)?;
		let across = p.to.w < EDGE_EPS;
		// It runs out toward its far edge, its neighbor coming from the near one.
		let after = if across {
			p.to.x > p.from.x + EDGE_EPS
		} else {
			p.to.y > p.from.y + EDGE_EPS
		};
		let (at, width, from, len) = match (across, after) {
			(true, true) => (pane.x, c.x - pane.x, c.y, c.h),
			(true, false) => (c.x + c.w, pane.x + pane.w - c.x - c.w, c.y, c.h),
			(false, true) => (pane.y, c.y - pane.y, c.x, c.w),
			(false, false) => (c.y + c.h, pane.y + pane.h - c.y - c.h, c.x, c.w),
		};
		if width < 1.0 || len <= 0.0 {
			return None;
		}
		let shift = (edge_of(p.to, across, after) - edge_of(p.from, across, after)) * scale(across);
		let fade = frames([
			Frame::new().set(Property::Opacity, "1"),
			Frame::new().at(0.6).set(Property::Opacity, "1"),
			Frame::new().set(Property::Opacity, "0"),
		]);
		Some(Cut {
			gap:   Gap { across, at, width, from, len },
			ride:  (at, at + shift),
			sides: vec![(root, seam_side(across, !after))],
			keys:  (fade, t.duration),
		})
	};
	let mut nodes = Vec::new();
	let mut anims = Vec::new();
	let mut corners = Vec::new();
	let mut end = 0.0_f64;
	for seam in seams {
		let cut = if seam.fuses {
			fuse(ui, seam)
		} else {
			part(ui, seam)
		};
		let Some(Cut { gap: g, ride, sides, keys: (keys, ms) }) = cut else {
			continue;
		};
		for (root, side) in sides {
			ui.add_class(root, side);
			corners.push((root, side));
		}
		let node = ui!(ui, stage.root => <div class="tn-seam" aria-hidden="true"/>).root;
		let (x, y, bw, bh, along) = if g.across {
			(g.at, g.from, g.width, g.len, Property::Left)
		} else {
			(g.from, g.at, g.len, g.width, Property::Top)
		};
		ui.set_style(
			node,
			InlineStyle::new()
				.with(Property::Left, x)
				.with(Property::Top, y)
				.with(Property::Width, bw)
				.with(Property::Height, bh),
		);
		let ride = frames([
			Frame::new().set(along, px(f64::from(ride.0))),
			Frame::new().set(along, px(f64::from(ride.1))),
		]);
		anims.push(ui.animate(node, ride, t));
		anims.push(ui.animate(node, keys, timing(ms, TimingFunction::Linear, Fill::Forwards)));
		nodes.push(node);
		end = end.max(ms);
	}
	if nodes.is_empty() {
		return;
	}
	let timer = ui.after(end, end_seams);
	stage.seams = Some(Seams { nodes, anims, corners, timer });
}

/// A seam's 60 Hz keyframes and their duration (ms) for cards `gap` apart
/// facing each other over `len` (px; `across`: side by side): held as one
/// body for [`SEAM_HOLD_MS`], then drawn apart on [`SEAM_SPRING`] until
/// it lets go ([`seam_frame`]).
fn pinch_frames(gap: f64, len: f64, across: bool) -> (Vec<KeyframeSpec>, f64) {
	const DT: f64 = 1.0 / 60.0;
	let mut pinch = Spring::default();
	let mut keys = Vec::new();
	let mut t = 0.0_f64;
	loop {
		let settled = (pinch.x - 1.0).abs() < 0.002 && pinch.v.abs() < 0.02;
		if settled || t > 1.2 {
			keys.push(seam_frame(gap, len, across, 1.0).into());
			break;
		}
		keys.push(seam_frame(gap, len, across, pinch.x).into());
		let held = (t + DT - SEAM_HOLD_MS / 1000.0).clamp(0.0, DT);
		pinch.step(1.0, SEAM_SPRING.0, SEAM_SPRING.1, held);
		t += DT;
	}
	(keys, t * 1000.0)
}

/// The seam `p` of the way apart, as a `-stencil-shape` in its box's px:
/// the two cards' facing edges as [`SEAM_DEPTH`]-deep strips just outside
/// the box, in a smooth union strong enough to fill the gap between them.
/// The strips shorten toward the middle and the union lets go at the end,
/// so the join narrows to a waist and snaps; at 1 nothing is left.
fn seam_frame(gap: f64, len: f64, across: bool, p: f64) -> Frame {
	let span = len * (1.0 - p);
	let smooth = (4.0 * gap).max(20.0) * (1.0 - ramp(p, 0.6, 1.0));
	let at = (len - span) / 2.0;
	let radius = (span / 2.0).min(6.0);
	let strip = |off: f64| {
		let [x, y, w, h] = if across {
			[off, at, SEAM_DEPTH, span]
		} else {
			[at, off, span, SEAM_DEPTH]
		};
		format!("round-rect({} {} {} {} / {})", px(x), px(y), px(w), px(h), px(radius))
	};
	Frame::new().set(
		Property::StencilShape,
		format!("shape-union({}, {}, {})", px(smooth), strip(-SEAM_DEPTH), strip(gap)),
	)
}

/// Takes the split seams away: pinched apart, or a new arrangement came.
fn end_seams(app: &mut Tern) {
	let Some(seams) = app.stage.seams.take() else {
		return;
	};
	app.ui.cancel_timer(seams.timer);
	for anim in seams.anims {
		app.ui.anim_cancel(anim);
	}
	for node in seams.nodes {
		app.ui.remove(node);
	}
	for (root, side) in seams.corners {
		if app.ui.contains(root) {
			app.ui.remove_class(root, side);
		}
	}
}

/// Moves `node`'s box itself from `from` to `to` (fractions of the stage,
/// as `left`/`top`/`width`/`height` percentages): it is laid out anew every
/// frame, so the grid inside follows its size ([`tick`] fits it).
fn travel(ui: &mut stencil_ui::Ui<Tern>, node: NodeId, from: Rect, to: Rect, t: Timing) -> AnimId {
	let frame = |r: Rect| {
		let pct = |v: f32| format!("{}%", v * 100.0);
		Frame::new()
			.set(Property::Left, pct(r.x))
			.set(Property::Top, pct(r.y))
			.set(Property::Width, pct(r.w))
			.set(Property::Height, pct(r.h))
	};
	ui.animate(node, frames([frame(from), frame(to)]), t)
}

/// What sets a pane's ripple off ([`ripple`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ripple {
	/// Its program rang the bell: the edge flash, and the terminal ripples
	/// from its cursor.
	Bell,
	/// Files dropped onto its terminal: a smaller ripple from the drop.
	Drop,
}

impl Ripple {
	/// The `.tn-body` class running it (stage.css).
	const fn class(self) -> &'static str {
		match self {
			Self::Bell => "rip-bell",
			Self::Drop => "rip-drop",
		}
	}

	/// How long it runs (ms).
	const fn ms(self) -> f64 {
		match self {
			Self::Bell => BELL_MS,
			Self::Drop => DROP_MS,
		}
	}
}

/// Ripples `view`'s terminal from viewport point `at` (`None`: the body's
/// middle) for `kind`, restarting one under way; a bell also flashes the
/// pane's edge, the whole of it in a pane with no grid. The center goes in
/// as `--tn-rx`/`--tn-ry` on `.tn-body`; one timer takes class and center
/// away.
fn ripple(
	ui: &mut stencil_ui::Ui<Tern>,
	view: &mut PaneView,
	kind: Ripple,
	at: Option<(f32, f32)>,
) {
	if let Some(timer) = view.ripple.take() {
		ui.cancel_timer(timer);
		end_ripple(ui, view);
		// The classes come back on a fresh style, so their runs restart.
		ui.flush();
	}
	if kind == Ripple::Bell {
		ui.add_class(view.root, "bell");
	}
	if view.body.grid().is_some() {
		let b = ui.rect(view.inner);
		let (x, y) = at.unwrap_or((b.x + b.w / 2.0, b.y + b.h / 2.0));
		ui.style(view.inner)
			.var("--tn-rx", Length::Px(x - b.x))
			.var("--tn-ry", Length::Px(y - b.y));
		ui.add_class(view.inner, kind.class());
	}
	let id = view.id;
	view.ripple = Some(ui.after(kind.ms(), move |app: &mut Tern| {
		let Tern { ui, stage, .. } = app;
		if let Some(view) = stage.panes.iter_mut().find(|v| v.id == id) {
			view.ripple = None;
			end_ripple(ui, view);
		}
	}));
}

/// Takes `view`'s ripple and bell flash away.
fn end_ripple(ui: &mut stencil_ui::Ui<Tern>, view: &PaneView) {
	ui.remove_class(view.root, "bell");
	for kind in [Ripple::Bell, Ripple::Drop] {
		ui.remove_class(view.inner, kind.class());
	}
	ui.style(view.inner)
		.clear_var("--tn-rx")
		.clear_var("--tn-ry");
}

/// Ripples pane `id`'s terminal from viewport point (`x`, `y`), where
/// files dropped onto it went in ([`super::files::drag`]).
pub fn drop_ripple(app: &mut Tern, id: u64, x: f32, y: f32) {
	let Tern { ui, stage, .. } = app;
	if let Some(view) = stage.panes.iter_mut().find(|v| v.id == id) {
		ripple(ui, view, Ripple::Drop, Some((x, y)));
	}
}

/// Lands the rearrangement under way: the held panes take their new boxes
/// at the next sync, the ghosts go, the animations end.
pub fn end_motion(app: &mut Tern) {
	let Some(motion) = app.stage.motion.take() else {
		return;
	};
	if let Some(timer) = motion.timer {
		app.ui.cancel_timer(timer);
	}
	for anim in motion.anims {
		app.ui.anim_cancel(anim);
	}
	for ghost in motion.ghosts {
		app.ui.remove(ghost);
	}
}

/// Places the divider grips, rebuilding them when the set of splits
/// changes (never mid-drag: the dragged grip keeps its pointer capture).
fn sync_dividers(
	app: &mut Tern,
	dividers: &[crate::layout::Divider],
	root: Option<&crate::layout::Node>,
) {
	let ids: Vec<u64> = dividers.iter().map(|d| d.split).collect();
	let shown: Vec<u64> = app.stage.dividers.iter().map(|(id, _)| *id).collect();
	let ui = &mut app.ui;
	if ids != shown {
		for (_, node) in app.stage.dividers.drain(..) {
			ui.remove(node);
		}
		for d in dividers {
			let split = d.split;
			let r = ui!(ui, app.stage.root =>
				<div class="tn-div" title="Drag to resize · double-click to even out"
					on:pointerdown={move |app: &mut Tern, ev| drag_start(app, split, ev)}
					on:pointermove={drag_move}
					on:pointerup={drag_end}
					on:dblclick={move |app: &mut Tern, _| { app.session.set_ratio(split, 0.5, floor(app)); sync(app); }}/>
			);
			ui.add_class(r.root, if d.axis == Axis::Row { "row" } else { "col" });
			app.stage.dividers.push((split, r.root));
		}
	}
	for d in dividers {
		let Some(&(_, node)) = app.stage.dividers.iter().find(|(id, _)| *id == d.split) else {
			continue;
		};
		let at = d.at(root.and_then(|r| r.ratio(d.split)).unwrap_or(0.5)) * 100.0;
		let a = d.area;
		let style = match d.axis {
			Axis::Row => InlineStyle::new()
				.with(Property::Left, Length::Percent(at))
				.with(Property::Top, Length::Percent(a.y * 100.0))
				.with(Property::Height, Length::Percent(a.h * 100.0)),
			Axis::Column => InlineStyle::new()
				.with(Property::Top, Length::Percent(at))
				.with(Property::Left, Length::Percent(a.x * 100.0))
				.with(Property::Width, Length::Percent(a.w * 100.0)),
		};
		ui.set_style(node, style);
	}
}

/// The smallest pane as a [`Floor`] of the stage at its last layout.
///
/// [`MIN_COLS`] by [`MIN_ROWS`] cells of the focused grid's measure (else
/// any grid's) plus the tallest header the active tab's panes show; none
/// before a grid measured its cell or the stage was laid out.
pub fn floor(app: &Tern) -> Floor {
	let cell = app
		.session
		.focus_id()
		.and_then(|id| app.stage.grid(id))
		.and_then(Grid::cell)
		.or_else(|| app.stage.panes.iter().find_map(|v| v.body.grid()?.cell()));
	let Some((cw, ch)) = cell.map(stencil_termview::Cell::size) else {
		return Floor::NONE;
	};
	let tab = app.session.tab();
	let head = app
		.stage
		.panes
		.iter()
		.filter(|v| tab.is_some_and(|t| t.root.contains(v.id)))
		.map(|v| app.ui.box_size(v.bar)[1])
		.fold(0.0, f32::max);
	let [w, h] = app.ui.box_size(app.stage.root);
	Floor::new((MIN_COLS * cw, MIN_ROWS.mul_add(ch, head)), (w, h))
}

/// Starts dragging split `split`'s divider.
fn drag_start(app: &mut Tern, split: u64, ev: &mut Event) {
	let divider = app.session.tab().and_then(|t| {
		let (_, dividers) = t.root.layout(Rect::FULL);
		dividers.into_iter().find(|d| d.split == split)
	});
	let Some(d) = divider else {
		return;
	};
	ev.prevent();
	ev.stop();
	app.ui.set_pointer_capture(ev.current);
	app.ui.add_class(ev.current, "dragging");
	app.stage.drag = Some(Drag { split, axis: d.axis, area: d.area });
}

/// Follows the pointer with the dragged divider.
fn drag_move(app: &mut Tern, ev: &mut Event) {
	let Some(d) = app.stage.drag else {
		return;
	};
	let r = app.ui.rect(app.stage.root);
	if r.w <= 0.0 || r.h <= 0.0 {
		return;
	}
	let ratio = match d.axis {
		Axis::Row => ((ev.x - r.x) / r.w - d.area.x) / d.area.w,
		Axis::Column => ((ev.y - r.y) / r.h - d.area.y) / d.area.h,
	};
	app.session.set_ratio(d.split, ratio, floor(app));
	sync(app);
}

/// Ends a divider drag.
fn drag_end(app: &mut Tern, ev: &mut Event) {
	if app.stage.drag.take().is_some() {
		app.ui.remove_class(ev.current, "dragging");
		app.render();
	}
}

/// Refreshes the file blocks' toolbar facts (`Ln 12, Col 4`, the image
/// size) after a caret or selection moved: only the facts slot changes,
/// so no full stage sync runs on the typing path.
pub fn sync_heads(app: &mut Tern) {
	let _span = tracing::trace_span!("pane_heads").entered();
	let Tern { ui, stage, .. } = app;
	for view in &mut stage.panes {
		let Some(facts) = view.body.file().map(FileView::summary) else {
			continue;
		};
		let Some(file) = view.head.as_mut().and_then(|h| h.file.as_mut()) else {
			continue;
		};
		if file.facts != facts {
			if let Some(bar) = view.body.file_mut() {
				bar.set_facts(ui, &facts);
			}
			file.facts = facts;
		}
	}
}

/// Syncs a pane's header (`studio`: titled as a window title, like the
/// studio layout's tabs, [`Pane::caption`]): the title, the directory
/// unless the title already says it (a `lone` pane's hidden title says
/// nothing), and the directory's `git` part.
fn sync_head(
	ui: &mut stencil_ui::Ui<Tern>,
	view: &mut PaneView,
	pane: &Pane,
	git: Option<Summary>,
	zoomed: bool,
	lone: bool,
	studio: bool,
	float: Option<bool>,
) {
	let size = pane
		.term
		.as_ref()
		.map_or((0, 0), |t| (t.screen().cols(), t.screen().rows()));
	// A browser block's header names its site where a shell's names its
	// directory.
	let web = pane.page();
	let file = pane.file().map(|b| FileHead {
		dirty:   b.dirty,
		preview: b.preview,
		saving:  view.body.file().is_some_and(FileView::saving),
		facts:   view.body.file().map(FileView::summary).unwrap_or_default(),
		icon:    b.glyph().icon(),
	});
	let head = Head {
		title: if studio { pane.caption() } else { pane.label() },
		// The process table has no directory to name; a file block's
		// toolbar names its location, a git block's its branch, a SQLite
		// block's its database.
		cwd: if pane.file().is_some()
			|| pane.procs().is_some()
			|| pane.screen().is_some()
			|| pane.git().is_some()
			|| pane.sqlite().is_some()
			|| pane.notebook().is_some()
			|| pane.profile().is_some()
		{
			String::new()
		} else {
			web.map_or_else(|| display_path(&pane.cwd), Page::site)
		},
		size,
		busy: pane.busy(),
		failed: pane
			.last
			.as_ref()
			.map(|l| l.status)
			.filter(|&s| s != 0 && pane.running.is_none()),
		zoomed,
		float,
		lone,
		agent: pane.command.is_some(),
		git: git.filter(|_| pane.body.is_program()),
		file,
	};
	if view.head.as_ref() == Some(&head) {
		return;
	}
	if let Some(icon) = head.file.as_ref().map(|f| f.icon)
		&& view
			.head
			.as_ref()
			.and_then(|h| h.file.as_ref())
			.map(|f| f.icon)
			!= Some(icon)
	{
		ui.clear_children(view.glyph);
		Component::<Tern>::mount(icon, ui, view.glyph);
	}
	ui.toggle_class(view.root, "agent", head.agent);
	let label = match &head.file {
		Some(f) if f.dirty => format!("File block, {}, edited", head.title),
		Some(_) => format!("File block, {}", head.title),
		None if web.is_some() => String::from("Browser block"),
		None if pane.procs().is_some() => String::from("Task-manager block"),
		None if pane.screen().is_some() => String::from("Screen block"),
		None if pane.git().is_some() => String::from("Git block"),
		None if pane.sqlite().is_some() => format!("SQLite block, {}", head.title),
		None if pane.notebook().is_some() => format!("Notebook block, {}", head.title),
		None if pane.profile().is_some() => format!("Profile block, {}", head.title),
		None if head.agent => String::from("Agent block"),
		None => String::from("Shell block"),
	};
	ui.set_attr(view.root, "aria-label", label);
	ui.toggle_class(view.title, "preview", head.file.as_ref().is_some_and(|f| f.preview));
	ui.set_text(view.title, &head.title);
	if let Some(f) = head.file.as_ref().filter(|f| f.dirty || f.saving) {
		let dot = ui!(ui, view.title => <span class="tn-dirty" role="img"/>).root;
		ui.toggle_class(dot, "saving", f.saving);
		ui.set_attr(dot, "aria-label", if f.saving { "Saving" } else { "Edited" });
		ui.set_attr(
			dot,
			"title",
			if f.saving {
				"Saving…"
			} else {
				"Unsaved changes  ⌘S"
			},
		);
	}
	// The title hides in a lone pane's header; its name stays for hover and AT.
	ui.set_attr(view.bar, "title", head.title.clone());
	ui.set_attr(view.bar, "aria-label", head.title.clone());
	// A caption (`~/dir - zsh`, `~/dir: make - make`) already names it.
	let said = !head.lone
		&& (head.title == head.cwd
			|| head
				.title
				.strip_prefix(head.cwd.as_str())
				.is_some_and(|rest| rest.starts_with(" - ") || rest.starts_with(": ")));
	super::place::path(ui, view.cwd, if said { "" } else { head.cwd.as_str() });
	ui.set_attr(view.cwd, "title", head.cwd.clone());
	view.git.sync(ui, head.git.as_ref());
	ui.toggle_class(view.git.root, "sep", !said);
	// A file block's facts sit in its toolbar, before the mode control.
	let size = if let Some(file) = &head.file {
		if let Some(bar) = view.body.file_mut() {
			bar.set_facts(ui, &file.facts);
		}
		String::new()
	} else if head.size.0 > 0 {
		format!("{}×{}", head.size.0, head.size.1)
	} else {
		String::new()
	};
	ui.set_text(view.size, &size);
	ui.clear_children(view.status);
	if head.agent {
		ui!(ui, view.status => <span class="tn-kind" title="Agent block  ⇧⌘A"><i:sparkle/>"Agent"</span>);
	}
	if head.busy {
		StatusDot::new(DotState::Live)
			.title("Running")
			.mount(ui, view.status);
	} else if let Some(status) = head.failed {
		ui!(ui, view.status => <span class="tn-exit">{format!("exit {status}")}</span>);
	}
	ui.clear_children(view.zoom);
	let keys = Command::Zoom.shortcut();
	let (icon, label, name) = match head.float {
		Some(true) => (
			stencil_icons::Icon::Shrink,
			format!("Restore picture in picture  {keys}"),
			"Restore picture in picture",
		),
		Some(false) => (
			stencil_icons::Icon::Expand,
			format!("Expand picture in picture  {keys}"),
			"Expand picture in picture",
		),
		None if head.zoomed => {
			(stencil_icons::Icon::Shrink, format!("Restore pane  {keys}"), "Restore pane")
		},
		None => (stencil_icons::Icon::Expand, Command::Zoom.title(), "Zoom block"),
	};
	Component::<Tern>::mount(icon, ui, view.zoom);
	ui.set_attr(view.zoom, "title", label);
	ui.set_attr(view.zoom, "aria-label", name);
	ui.toggle_class(view.zoom, "on", head.zoomed || head.float == Some(true));
	ui.clear_children(view.pipb);
	let pip = Command::Pip.shortcut();
	let (icon, label, name) = if head.float.is_some() {
		(stencil_icons::Icon::PipExit, format!("Return to split  {pip}"), "Return to split")
	} else {
		(stencil_icons::Icon::Pip, Command::Pip.title(), "Picture in picture")
	};
	Component::<Tern>::mount(icon, ui, view.pipb);
	ui.set_attr(view.pipb, "title", label);
	ui.set_attr(view.pipb, "aria-label", name);
	view.head = Some(head);
}

/// Syncs a pane's exit or error card.
fn sync_card(ui: &mut stencil_ui::Ui<Tern>, view: &mut PaneView, pane: &Pane) {
	let card = match (&pane.error, pane.exited) {
		(Some(error), _) => Card::Error(error.clone(), pane.plugin.is_some()),
		(None, Some(status)) => Card::Exited(status, display_path(&pane.cwd)),
		(None, None) => Card::None,
	};
	if view.shown.as_ref() == Some(&card) {
		return;
	}
	ui.clear_children(view.card);
	ui.toggle_class(view.root, "ended", card != Card::None);
	let id = view.id;
	let (title, detail, retry) = match &card {
		Card::None => {
			view.shown = Some(card);
			return;
		},
		Card::Exited(status, cwd) => (format!("Shell exited with {status}"), cwd.clone(), "Restart"),
		Card::Error(error, block) => (
			format!("Could not start the {}", if *block { "block" } else { "shell" }),
			error.clone(),
			"Retry",
		),
	};
	ui!(ui, view.card =>
		<div class="tn-card" role="alert">
			<span class="tn-card-ic"><i:warn/></span>
			<div class="tn-card-t">{title}</div>
			<div class="tn-card-s">{detail}</div>
			<div class="tn-card-row">
				<button class="btn sm" on:click={move |app: &mut Tern, _| { app.session.restart(id); app.render(); }}>
					<i:rewind/>{retry}<Kbds keys={&["↵"]}/>
				</button>
				<button class="btn sm quiet" on:click={move |app: &mut Tern, _| { super::guard::close(app, super::guard::Target::Pane(id)); }}>
					"Close"<Kbds keys={&Command::ClosePane.keys()}/>
				</button>
			</div>
		</div>
	);
	view.shown = Some(card);
}

/// Syncs a pane's progress bar (OSC 9;4).
fn sync_progress(
	ui: &mut stencil_ui::Ui<Tern>,
	view: &mut PaneView,
	progress: Option<(ProgressState, u8)>,
) {
	if view.prog == progress {
		return;
	}
	view.prog = progress;
	let bar = view.progress;
	ui.toggle_class(bar, "on", progress.is_some());
	let state = progress.map(|(s, _)| s);
	ui.toggle_class(bar, "err", state == Some(ProgressState::Error));
	ui.toggle_class(bar, "paused", state == Some(ProgressState::Paused));
	ui.toggle_class(bar, "ind", state == Some(ProgressState::Indeterminate));
	let width = match progress {
		Some((ProgressState::Indeterminate, _)) => 30,
		Some((_, percent)) => percent.min(100),
		None => 0,
	};
	ui.style(bar)
		.set(Property::Width, Length::Percent(f32::from(width)));
}

/// Gives the keyboard back after a transient surface (overlay, popover,
/// dialog, sheet) closes: to `prev` (what held focus when it opened) while
/// it is still mounted and shown, else to the focused pane's grid
/// ([`focus_grid`]). A pane's own input always goes through [`focus_grid`]:
/// the focused pane may have changed.
pub fn return_focus(app: &mut Tern, prev: Option<NodeId>) {
	let back = prev.filter(|&n| {
		app.ui.contains(n)
			&& n != app.ui.body()
			&& app.ui.is_attached(n)
			&& !app.ui.has_class(n, "tv-input")
			&& app.ui.closest(n, "[hidden]").is_none()
			&& app.ui.rect(n).w > 0.0
	});
	match back {
		Some(n) => stencil_kit::focus::focus(&mut app.ui, n),
		None => focus_grid(app),
	}
}

/// Gives the focused pane's grid keyboard focus unless an overlay or
/// another text field holds it.
pub fn focus_grid(app: &mut Tern) {
	if super::gate::is_shown(app)
		|| palette::is_open(app)
		|| menus::is_open(app)
		|| find::has_focus(app)
		|| super::inbox::is_open(app)
		|| super::peek::is_open(app)
		|| super::quicklook::is_open(app)
		|| super::lightbox::is_open(app)
		|| super::glass::is_open(app)
		|| super::prefs::has_focus(app)
		|| super::files::has_focus(app)
		|| (super::carly::is_open(app)
			&& app
				.ui
				.focused()
				.is_some_and(|f| app.ui.closest(f, "#carly").is_some()))
	{
		return;
	}
	// A popover a control opened under `<body>` (a select's options, a
	// color picker) keeps the keys: taking them closes it.
	if app
		.ui
		.focused()
		.is_some_and(|f| app.ui.closest(f, ".pop").is_some())
	{
		return;
	}
	let Some(id) = app.session.focus_id() else {
		return;
	};
	// A shown field outside the panes (the find bar, a sheet), or in the
	// focused block, keeps the keys; one left in another block (a
	// task-manager block's filter) or hidden with its surface gives them up.
	let mine = app.stage.pane_root(id);
	let typing_elsewhere = app.ui.focused().is_some_and(|f| {
		let pane = app.ui.closest(f, ".tn-pane");
		app.ui.closest(f, "input,textarea").is_some()
			&& !app.ui.has_class(f, "tv-input")
			&& (pane.is_none() || pane == mine)
			&& app.ui.rect(f).w > 0.0
	});
	if typing_elsewhere {
		return;
	}
	// A git block: its commit list takes the keys unless something in the
	// block holds them.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	if app.stage.git(id).is_some() {
		super::git::focus(app, id);
		return;
	}
	let Tern { ui, stage, .. } = app;
	if let Some(view) = stage.file_mut(id) {
		// A file block: its shown view takes the keys unless focus is
		// already inside the block (its location field, find bar, a
		// popover).
		if !view.holds_focus(ui) {
			view.focus(ui);
		}
		return;
	}
	if let Some(view) = stage.procs(id) {
		// A task-manager block: its table takes the keys unless its filter
		// (or anything else in it) holds them.
		if !view.holds_focus(ui) {
			view.focus(ui);
		}
		return;
	}
	if let Some(view) = stage.screen(id) {
		// A screen block: its display takes the keys (for its host, or
		// Tern's own chords) unless its toolbar holds them.
		if !view.holds_focus(ui) {
			view.focus(ui);
		}
		return;
	}
	#[cfg(not(target_arch = "wasm32"))]
	if let Some(view) = stage.sqlite(id) {
		// A SQLite block: its area takes the keys unless something in the
		// block (a field, the grid, its bar) holds them.
		if !view.holds_focus(ui) {
			view.focus(ui);
		}
		return;
	}
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	if let Some(view) = stage.notebook(id) {
		// A notebook block: its cell list takes the keys (command mode)
		// unless something in the block (an editor, the stdin field, its
		// bar) holds them.
		if !view.holds_focus(ui) {
			view.focus(ui);
		}
		return;
	}
	if let Some(view) = stage.board(id) {
		// A board block: its cards take the keys unless something in the
		// block (the inline editor, the filter, the details) holds them.
		if !view.holds_focus(ui) {
			view.focus(ui);
		}
		return;
	}
	if let Some(view) = stage.profiler(id) {
		// A profile block: its graph takes the keys unless something in
		// the block (the search, the functions sheet) holds them.
		if !view.holds_focus(ui) {
			view.focus(ui);
		}
		return;
	}
	match stage.grid_mut(id) {
		Some(grid) if !grid.focused(ui) => grid.focus(ui),
		Some(_) => {},
		// A browser block: its page takes the keys (natively), so no other
		// pane's grid keeps them.
		None => {
			if ui.focused().is_some_and(|f| ui.has_class(f, "tv-input")) {
				ui.blur();
			}
		},
	}
}

/// The fits of a frame, once it is laid out ([`stencil_window::Doc::fit`]):
/// every visible pane's views and grid ([`super::surface::fit`]); the tab
/// bar shows a grid size that changed in the same frame.
pub fn fit(app: &mut Tern) {
	let _span = tracing::trace_span!("stage_fit").entered();
	let visible = app.session.tab().map(|t| t.visible()).unwrap_or_default();
	let focus = app.session.tab().map(|t| t.focus);
	let shown = super::surface::Cx::of(app, true);
	let mut asks = Vec::new();
	let mut resized = false;
	let Tern { ui, session, stage, .. } = app;
	for view in &mut stage.panes {
		let Some(grid) = view.body.grid_mut().filter(|_| visible.contains(&view.id)) else {
			continue;
		};
		let Some(pane) = session.pane_mut(view.id) else {
			continue;
		};
		let live = pane.term.is_some();
		let caption = pane.label();
		let me = super::surface::PaneCx {
			id:      view.id,
			focused: focus == Some(view.id),
			caption: &caption,
		};
		if let Some(term) = pane.term.as_mut().or(pane.ended.as_mut()) {
			resized |=
				super::surface::fit(ui, grid, &mut view.surfaces, term, &me, &shown, live, &mut asks);
		}
	}
	super::surface::answer(app, asks);
	if resized {
		super::tabbar::sync(app);
	}
}

/// Makes room for panes at their floor, steps the grids (blinks, glides,
/// echo predictions) and syncs the visible panes' surface views; returns
/// whether frames are needed.
pub fn tick(app: &mut Tern) -> bool {
	let _span = tracing::trace_span!("stage_tick").entered();
	// The stage shrank (or the font grew) under panes at their floor: the
	// dividers make room before the grids follow.
	if app.session.fit(floor(app)) {
		sync(app);
	}
	let visible = app.session.tab().map(|t| t.visible()).unwrap_or_default();
	let focus = app.session.tab().map(|t| t.focus);
	let window = app.session.window_focused;
	let shown = super::surface::Cx::of(app, true);
	let Tern { ui, session, stage, .. } = app;
	let mut frames = false;
	for view in &mut stage.panes {
		let Some(grid) = view.body.grid_mut().filter(|_| visible.contains(&view.id)) else {
			continue;
		};
		// Remote panes echo predictively while their link is slow.
		let echo = session
			.pane_rtt(view.id)
			.map(|rtt| stencil_termview::predict::Echo {
				srtt:   rtt.as_secs_f64() * 1000.0,
				prompt: session.pane(view.id).is_some_and(|p| p.running.is_none()),
			});
		grid.set_echo(echo);
		let term = session.pane_mut(view.id).and_then(|p| p.term.as_mut());
		frames |= grid.tick(ui, term, window);
		// A pane that never had a surface, or whose last one is dropped, has
		// nothing to sync.
		if let Some(pane) = session.pane_mut(view.id)
			&& !(view.surfaces.is_empty()
				&& pane
					.term
					.as_ref()
					.is_none_or(|t| t.screen().surfaces().iter().len() == 0))
		{
			let caption = pane.label();
			let me = super::surface::PaneCx {
				id:      view.id,
				focused: focus == Some(view.id),
				caption: &caption,
			};
			if let Some(term) = pane.term.as_mut() {
				frames |= super::surface::tick(ui, grid, &mut view.surfaces, term, &me, &shown);
			}
		}
	}
	frames |= super::file::tick(app, &visible, window);
	super::procs::fit(app);
	super::board::fit(app);
	super::profiler::fit(app);
	frames |= super::screen::tick(app);
	#[cfg(not(target_arch = "wasm32"))]
	super::sqlite::fit(app);
	#[cfg(not(target_arch = "wasm32"))]
	{
		frames |= super::sqlite::tick(app, window);
	}
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	{
		super::notebook::fit(app);
		frames |= super::notebook::tick(app, window);
	}
	// The find bar keeps out of the current match's way as the view moves.
	find::follow(app);
	frames
}

/// The grid size of every visible pane (automation state).
pub fn sizes(app: &Tern) -> Vec<(u64, u16, u16)> {
	let visible = app.session.tab().map(|t| t.visible()).unwrap_or_default();
	visible
		.into_iter()
		.filter_map(|id| {
			let t = app.session.pane(id)?.term.as_ref()?;
			Some((id, t.screen().cols(), t.screen().rows()))
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use stencil_kit::Select;
	use stencil_ui::{Component, InputEvent, Modifiers, Pointer, PointerButton, Ui};

	use super::*;
	use crate::{session::Session, settings::Settings};

	/// Delivers the Focus/Blur events focus moves queued, as a frame does.
	fn deliver(app: &mut Tern) {
		Ui::dispatch_pending(app, |app: &mut Tern| &mut app.ui);
	}

	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	#[test]
	fn canvas_actions_are_delivered_without_a_layout_pass() {
		use stencil_plugins::block::canvas::KIND;

		use crate::view::carly::{lua, tools::Outcome};

		let settings = Settings {
			shell: String::from("/bin/sh"),
			reduce_motion: crate::settings::ReduceMotion::On,
			..Settings::default()
		};
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.session.set_wake(Arc::new(|| {}));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		let call = stencil_carly::Call {
			id:     String::from("canvas-click"),
			name:   String::from("lua"),
			origin: stencil_carly::Origin::User,
			args:   serde_json::json!({"code": r#"
				return cx.canvas:open {
					title = "CI", about = "Retry checks CI status.",
					view = tern.ui.node("badge", {text = "Retry", actions = {click = "retry"}}),
				}
			"#}),
		};
		let mut outcome = lua::run(&mut app, &call);
		let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
		loop {
			assert!(std::time::Instant::now() < deadline, "canvas Lua call settles");
			match outcome {
				Outcome::Now(answer) => {
					assert!(!answer.error, "{}", answer.text);
					break;
				},
				Outcome::Wait(mut pending) => {
					app.poll();
					if let Some(answer) = pending.step(&mut app, std::time::Instant::now()) {
						assert!(!answer.error, "{}", answer.text);
						break;
					}
					outcome = Outcome::Wait(pending);
					std::thread::sleep(std::time::Duration::from_millis(1));
				},
			}
		}
		let pane = app
			.session
			.panes
			.iter()
			.find(|p| p.plugin.as_ref().is_some_and(|p| p.kind == KIND))
			.expect("Lua opened a native canvas")
			.id;
		app.poll();
		app.poll();
		app.render();
		app.ui.update(0.0);
		fit(&mut app);
		app.ui.update(1000.0);
		deliver(&mut app);
		assert_eq!(
			crate::plugins::cx::canvas::metadata(&app.session, pane)
				.expect("native replica has metadata")
				.owner,
			"carly",
		);
		let badge = app
			.ui
			.query_all("[data-surface='plugin.tern.canvas'] .sf-badge")
			.unwrap()[0];
		let r = app.ui.rect(badge);
		let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
		let (button, pointer, mods) = (PointerButton::Primary, Pointer::MOUSE, Modifiers::default());
		Ui::handle_input(&mut app, |app: &mut Tern| &mut app.ui, InputEvent::PointerMove {
			x,
			y,
			pointer,
			mods,
		});
		stencil_window::Doc::tick(&mut app, 1000.0);
		app.ui.update(1000.0);
		stencil_window::Doc::fit(&mut app);
		app.ui.update(1000.0);
		Ui::handle_input(&mut app, |app: &mut Tern| &mut app.ui, InputEvent::PointerDown {
			x,
			y,
			button,
			clicks: 1,
			pointer,
			mods,
		});
		Ui::handle_input(&mut app, |app: &mut Tern| &mut app.ui, InputEvent::PointerUp {
			x,
			y,
			button,
			pointer,
			mods,
		});
		deliver(&mut app);
		// Only the input-frame update follows: no later tick or terminal wake.
		stencil_window::Doc::update(&mut app, 1000.0);
		let action = app
			.carly
			.last
			.as_ref()
			.expect("the Action fallback was queued");
		assert!(action.text.contains("[canvas action]"));
		assert!(action.text.contains("Retry checks CI status."));
	}

	#[test]
	fn a_sync_leaves_the_keys_in_an_open_popover() {
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.session.set_wake(Arc::new(|| {}));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		let pane = app.session.focus_id().expect("the first tab's pane");
		let Tern { ui, stage, .. } = &mut app;
		assert!(stage.grid_mut(pane).is_some_and(|g| g.focused(ui)), "the grid takes the keys");

		// A select's options open under `<body>`, outside every pane; a sync
		// (pane output re-renders the stage) must not take the keys back,
		// which would close them.
		let body = app.ui.body();
		let select = Select::<Tern, u8>::default()
			.option(0, "Code")
			.option(1, "Markdown")
			.value(0)
			.mount(&mut app.ui, body);
		app.ui.focus(select.root());
		select.open(&mut app.ui);
		deliver(&mut app);
		app.render();
		deliver(&mut app);
		assert!(select.is_open(&app.ui), "the options stay open");
	}

	#[test]
	fn a_render_while_new_tab_is_pressed_keeps_the_new_tab() {
		fn ui_of(app: &mut Tern) -> &mut Ui<Tern> {
			&mut app.ui
		}
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
		app.session.set_wake(Arc::new(|| {}));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		app.ui.update(0.0);
		deliver(&mut app);
		let add = app.ui.query_all(".tb-add").expect("parses")[0];
		let r = app.ui.rect(add);
		let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
		let (button, pointer, mods) = (PointerButton::Primary, Pointer::MOUSE, Modifiers::default());

		// The press focuses ＋; pane output re-renders before the release (a
		// wake: no frame delivers its events), handing the keys back to the
		// first tab's grid; the click then opens a tab whose grid takes them.
		let press = InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods };
		Ui::handle_input(&mut app, ui_of, press);
		app.render();
		Ui::handle_input(&mut app, ui_of, InputEvent::PointerUp { x, y, button, pointer, mods });
		assert_eq!(app.session.active, 1, "the new tab shows");
		let pane = app.session.focus_id().expect("the new tab's pane");
		let Tern { ui, stage, .. } = &mut app;
		assert!(stage.grid_mut(pane).is_some_and(|g| g.focused(ui)), "its grid has the keys");
		// The first tab's stale Focus took nothing back: no refocus queued the
		// next one, the two tabs trading focus every frame.
		assert!(!Ui::dispatch_pending(&mut app, ui_of), "focus settled");
	}
}
