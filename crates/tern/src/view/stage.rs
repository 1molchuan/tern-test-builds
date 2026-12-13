//! The panel: the active tab's panes, laid out by its split tree.
//!
//! Every pane of every tab keeps one mounted `.tn-pane` (a header shown
//! once a tab has several panes, a `stencil_termview::Grid`, a progress
//! bar and the exit/error card), so switching tabs never rebuilds a grid;
//! panes outside the active tab are hidden. Each `.tn-pane` paints into its
//! own retained fragment (`Document::set_retention`): a frame re-records only
//! the panes something changed in. Panes sit at percentages of the
//! stage, so the panel's resizes need no layout pass here; dividers are
//! 7 px grips over the split lines, dragged to change a split's ratio
//! (double-click: back to even). A drag takes the ratio once per frame
//! ([`tick`]), where the pointer last was: the panes it resizes lay out at
//! one width per frame, however many moves arrived since the last.
//! Unfocused panes are veiled, and a headerless split marks its focused
//! pane with a line along the top; the zoomed pane fills the stage. With no
//! tab open the stage shows the empty state.
//!
//! **Motion.** When the active tab's arrangement changes (a split, a closed
//! pane, a moved or swapped pane, zoom, evening out; not a divider drag,
//! which follows the pointer) every pane moves from where it shows to its
//! new place on a critically damped spring ([`pane_glide`], no overshoot)
//! that is all but there by [`SPLIT_MS`] for a split or a close (the new
//! pane slides in from the split's edge while its neighbor gives way),
//! [`MOVE_MS`] for a move, swap or drop, and [`ZOOM_MS`] for zoom (the
//! siblings pushed off the edges, clipped, never scaled). A pane that grows
//! or only moves is laid out at its new place at once (its grid resizes
//! once, as it sets off) and shown as a moving rectangle on `transform` and
//! `clip-path` ([`stencil_kit::motion::glide`]); one that shrinks travels
//! its box itself ([`travel`]), so its grid reflows frame by frame as it
//! gives way, as under a divider drag, and lands at its size with no step.
//! Every sampled spring ends within half a pixel of rest, so the landing
//! frame changes nothing. A new pane rides in pinned to its moving edge; a
//! closed pane's last frame slides out toward the edge its neighbor takes
//! over. The dividers travel with the panes after them.
//! The pane the user moved, the one that crosses others, rides above them
//! with the lift shadow on an opaque face (`.flying`), so no text ever
//! crosses text; every other pane keeps an edge with its neighbors' and
//! stays glass. A change during a motion retargets it: every
//! pane glides on from where it shows, at the speed it had. When the Files
//! pane shows, the panes give it room as to a split's new pane; when it
//! hides, they grow into its room as into a closed neighbor's, and the pane
//! rides their edge either way ([`resize_from`], [`glide_spring`]).
//!
//! **Switching tabs.** When a press selects another tab, the stage keeps
//! showing the tab it showed for [`LAG_MS`] ([`Lag`]), so the tab strip's
//! fill is on its way before the frame that shows the new tab's panes, which
//! can take a while; the fill holds still over that frame and runs on after.
//! A click or a key shows the new tab at once: a whole page never slides
//! for a press. A swipe in Tiles (unless Settings › Appearance › Slide
//! between tabs is off) hands its release to an endless carousel
//! ([`Slide`], [`carry`]): the tab leaving slides on out from where the
//! fingers left it as the new one comes in from the other side, a stage
//! width behind it. The way follows the step the swipe took ([`head`];
//! wrapping, past the last tab the first comes in from the right). A swipe
//! during a slide picks up where its tab stood, at the speed it had. The
//! tab leaving keeps its look and its last frame.
//! A tab on the carousel is the stage and the Files pane's room beside it:
//! the pane slides out with the tab leaving and back into its room once
//! the carousel settles ([`super::files::depart`]).
//!
//! **Warming up.** A pane the stage never laid out since it mounted (the
//! tabs the session daemon kept across a restart) would mount and measure
//! its whole transcript in the frame that first shows it. While the window
//! rests, the stage lays such panes out out of sight one at a time, nearest
//! the shown tab first, at their place in their tab, and fits them there
//! without telling their programs ([`Warming`]): the first switch to their
//! tab then costs what a return does. A tab shown before its panes warmed
//! up holds no frame either: their transcripts fill in a few blocks a frame,
//! unseen, then fade in ([`stencil_surface::View::pace`]), as do those whose
//! output moved their window off everything it held while out of sight
//! ([`stencil_surface::View::returned`]).

use stencil_editor::FileView;
use stencil_hash::{HashMap, HashSet};
use stencil_i18n::tr;
use stencil_kit::{
	DotState, Empty, Kbds, StatusDot,
	browser::BrowserView,
	font::quoted_families,
	motion::{
		Frame, Glide, Pin, SAMPLE_HZ, fling::SpringParams, frames, glide, presented, px, timing,
		translate,
	},
};
use stencil_math::{Size, Vec2};
use stencil_term::{ProgressState, Terminal};
use stencil_termview::{Cell, Grid, GridMenu, Options};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, InlineStyle, NodeId, Retention, TimerId,
	anim::{AnimId, Fill},
	css::{InsetRect, Length, Property, TimingFunction},
	gfx,
	retention::{Recording, Styling},
	ui,
};
use stencil_webview::WebEvent;

use super::{Tern, commands::Command, find, menus, palette};
use crate::{
	gitinfo::Summary,
	layout::{Axis, Divider, Floor, Node, Rect},
	profile::{self, FontStyle},
	session::{Pane, Session, Tab, place::Place},
	settings::{Ripples, Settings},
};

/// How long a bell marks a pane (ms): its terminal's ripple (stage.css
/// `tnRipBell`), the shorter edge flash inside it.
const BELL_MS: f64 = 1100.0;
/// A bell's edge flash alone (`tnBell`, stage.css), in ms.
const FLASH_MS: f64 = 500.0;

/// How long files dropped onto a terminal ripple it (ms, stage.css
/// `tnRipDrop`).
const DROP_MS: f64 = 700.0;

/// How long an agent's finished turn lights its pane's edge (ms, stage.css
/// `tnDone`): the ring closing, holding and breathing out ([`finish`]).
const FINISH_MS: f64 = 1500.0;

/// How long the focus stripe takes to pass from one pane to another (ms;
/// the `tnFocus*` animations in stage.css run as long).
const HANDOFF_MS: f64 = 260.0;
/// The classes of a focus handoff ([`hand_off_focus`]).
const HANDOFF: [&str; 4] = ["was", "go-l", "go-r", "go-c"];

/// How long a split or a closed pane takes to settle (ms).
pub const SPLIT_MS: f64 = 180.0;
/// How long moved, swapped or dropped panes take to reach their new slots
/// (ms).
pub const MOVE_MS: f64 = 250.0;
/// How long zooming a pane in or out takes (ms).
pub const ZOOM_MS: f64 = 310.0;
/// `ωt` by which a critically damped spring has covered 97 % of its way
/// from rest: `(1 + u)·e^(−u) = 0.03`.
const DONE_AT: f64 = 5.35;

/// The spring a rearrangement taking `ms` rides ([`SPLIT_MS`], [`MOVE_MS`],
/// [`ZOOM_MS`]): critically damped (no overshoot), its response such that
/// it has covered 97 % of the way by `ms`; its last sub-pixel tail runs on
/// unseen. Retargeted from where things show, at their speed.
fn pane_glide(ms: f64) -> Glide {
	Glide::new(std::f64::consts::TAU * ms / 1000.0 / DONE_AT, 0.0)
}

/// The spring the tab carousel slides on: a heavy object's smooth spring
/// (response .42 s, no bounce).
fn slide_spring() -> SpringParams {
	Glide::heavy().spring
}

/// A pane whose box itself travels ([`travel`]): laid out anew every
/// frame, so its grid reflows as it gives way, as under a divider drag,
/// and lands at its size with no step. Its rectangle (fractions of the
/// stage) is `to` plus each of x, y, w, h's offset on `spring`.
#[derive(Clone, Copy, Debug)]
struct Travel {
	/// The animation moving its box.
	anim:   AnimId,
	/// Where it lands.
	to:     Rect,
	/// Its offset from `to` as it set off (x, y, w, h).
	x0:     [f64; 4],
	/// And how fast that changed (per second).
	v0:     [f64; 4],
	/// When it set off (document ms).
	start:  f64,
	/// The spring.
	spring: SpringParams,
}

impl Travel {
	/// Where it shows at `now` and how fast each of x, y, w, h changes
	/// (fractions per second).
	fn at(&self, now: f64) -> (Rect, [f64; 4]) {
		let t = ((now - self.start) / 1000.0).max(0.0);
		let to = [self.to.x, self.to.y, self.to.w, self.to.h].map(f64::from);
		let (mut x, mut v) = ([0.0; 4], [0.0; 4]);
		for i in 0..4 {
			let (dx, dv) = self.spring.eval(self.x0[i], self.v0[i], t);
			x[i] = to[i] + dx;
			v[i] = dv;
		}
		#[expect(clippy::cast_possible_truncation, reason = "fractions of the stage")]
		(Rect::new(x[0] as f32, x[1] as f32, x[2] as f32, x[3] as f32), v)
	}
}

/// How long the stage keeps showing the tab it showed once the tab strip's
/// fill sets off toward another (ms, [`Lag`]): two 120 Hz frames, enough for
/// the fill to be visibly on its way, short enough that a click shows its
/// tab about as soon as a key does.
const LAG_MS: f64 = 16.0;

/// How long the stage rests after a warm-up before the next (ms,
/// [`Warming`]): the window takes input and draws between them.
const WARM_GAP_MS: f64 = 100.0;
/// The most frames a warm-up takes ([`Warming`]): its views fill their
/// windows a few blocks a frame ([`stencil_surface::View::pace`]); views
/// still settling after them finish when the pane shows.
const WARM_TRIES: u8 = 60;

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
	held:    Vec<(u64, Rect)>,
	/// The panes', ghosts' and dividers' animations.
	anims:   Vec<AnimId>,
	/// Closed panes' last frames, sliding out.
	ghosts:  Vec<NodeId>,
	/// The panes gliding (a change under way retargets them).
	moving:  Vec<u64>,
	/// The pane roots riding lifted (`.flying`) until it lands: the one
	/// moved, and one a motion it retargeted still carries.
	lifted:  Vec<NodeId>,
	/// Panes shown as a moving rectangle, by id: their glide.
	glides:  HashMap<u64, AnimId>,
	/// Panes whose box itself travels, by id.
	travels: HashMap<u64, Travel>,
	/// The end.
	timer:   Option<TimerId>,
	/// A tab switch sliding: `held` are the tab leaving.
	slide:   Option<Slide>,
	/// The sheets and tiles of the tab leaving on a slide, which stay
	/// where its Workplane last put them.
	cards:   Vec<u64>,
}

/// A tab switch on the carousel (Tiles, [`slide_way`]): the tab leaving
/// travels from `from` to `to` (px off its place along the stage, `to` a
/// tab away: the stage's width and the Files pane's room) as the new one
/// comes in beside it, a tab behind, to its place, both on
/// [`slide_spring`] from velocity `v`. The tab leaving stays laid out
/// (`Motion::held`) as it last showed: its classes, its grids' last
/// frames, the Files pane.
#[derive(Clone, Copy, Debug)]
struct Slide {
	/// When it began (document ms).
	start: f64,
	/// Where the tab leaving began (px off its place).
	from:  f32,
	/// Where it ends.
	to:    f32,
	/// How fast the tabs set off (px/s).
	v:     f64,
}

impl Slide {
	/// Where the tab coming in stands at `now` (px off its place) and how
	/// fast it moves (px/s): what a switch during the slide picks up.
	fn at(self, now: f64) -> (f32, f64) {
		let t = ((now - self.start) / 1000.0).max(0.0);
		let (x, v) = slide_spring().eval(f64::from(self.from - self.to), self.v, t);
		#[expect(clippy::cast_possible_truncation, reason = "px")]
		(x as f32, v)
	}
}

/// What the next tab switch's cause knows about its slide that the tabs'
/// order does not ([`head`], [`carry`]); every [`sync`] takes it.
#[derive(Clone, Copy, Debug, Default)]
struct Heading {
	/// The switch steps through the tabs this way, wrapping (1: the next).
	step: Option<isize>,
	/// Where the tab leaving stands (px off its place).
	from: Option<f32>,
}

/// A tab switch the stage lags behind the tab strip ([`lag`]): it shows
/// `tab` until `due`, then the session's tab ([`catch_up`]).
///
/// Showing a tab restyles, lays out and fits its panes on the UI thread (a
/// long transcript windowed again, a scrollback reflowing to a size it
/// missed while hidden). Done in the switch's own frame, that work held the
/// window on its last frame before anything answered; lagging, the fill
/// already moves.
#[derive(Debug)]
struct Lag {
	/// The tab still shown.
	tab: u64,
	/// When the session's tab shows (document ms).
	due: f64,
}

/// A pane the stage has not laid out since it mounted (one of a tab the
/// session daemon kept across a restart, not shown since), laid out out of
/// sight at its place in its tab ([`sync`], `.off.still`) and fitted there
/// without resizing its program or telling it anything ([`fit_warm`]): the
/// first switch to its tab then costs what a return does, rather than
/// mounting and measuring a whole transcript in the frame that shows it.
/// One pane at a time warms up while the window rests ([`resting`]),
/// [`WARM_GAP_MS`] apart, nearest the shown tab first ([`cold`]).
#[derive(Clone, Copy, Debug)]
struct Warming {
	/// The pane.
	pane:  u64,
	/// Fits it took ([`WARM_TRIES`]).
	tries: u8,
}

/// What a tab's panes wear wherever they lay out: on the stage, or out of
/// sight while one warms up ([`Warming`]).
struct Look {
	/// The tab's focused pane.
	focus:       Option<u64>,
	/// The pane its program's composer shows as typed in ([`typed_in`]).
	typed:       Option<u64>,
	/// The tab lays out several panes.
	multi:       bool,
	/// The tab holds one pane: its pill names it, so the header drops the
	/// title.
	lone:        bool,
	/// A focused `PiP` veils the tree under it, split or not.
	pip_focused: bool,
	/// The focused pane fills the tab.
	zoomed:      bool,
	/// The window names the panes' directories already ([`places_shown`]).
	places:      bool,
	/// Tree panes wear their headers (Preferences › Panes).
	headed:      bool,
}

impl Look {
	/// The look of `tab`'s panes (none: the empty stage).
	fn of(app: &Tern, tab: Option<&Tab>) -> Self {
		let focus = tab.map(|t| t.focus);
		let multi = tab.is_some_and(|t| t.laid().len() > 1);
		Self {
			focus,
			typed: typed_in(app, focus),
			multi,
			lone: tab.is_some_and(|t| t.root.leaves().len() == 1),
			pip_focused: tab.is_some_and(|t| t.pip(t.focus).is_some()),
			zoomed: tab.is_some_and(|t| t.zoomed),
			places: places_shown(app, tab),
			headed: app.session.settings.pane_headers.shows(multi),
		}
	}
}

/// Panes with their [`Path`]s.
type Paths = Vec<(u64, Path)>;

/// How one pane moves: from which rectangle to which (fractions of the
/// stage), shown on `transform` and `clip-path` ([`glide`]) while its box
/// stays laid out at `layout`, its content kept to the `pin` edges.
#[derive(Clone, Copy, Debug)]
struct Path {
	/// Where it starts (where it shows, once a motion under way moves it).
	from:   Rect,
	/// Where it ends.
	to:     Rect,
	/// Where the box is laid out meanwhile.
	layout: Rect,
	/// The edges its content keeps to.
	pin:    (Pin, Pin),
	/// A pane that stays on the stage ([`Path::kept`]): it follows a `from`
	/// taken from where it shows ([`present`]), and travels its own box
	/// when it shrinks ([`Path::shrinks`]).
	fit:    bool,
	/// How fast it moved as it set off (x, y, w, h, fractions per second):
	/// a motion under way's speed.
	v:      [f64; 4],
}

impl Path {
	/// A pane laid out at `layout` shown from `from` to `to`, content kept
	/// to the `pin` edges: a new pane riding in, a closed one sliding out, a
	/// zoomed pane's sibling pushed off an edge.
	const fn reveal(from: Rect, to: Rect, layout: Rect, pin: (Pin, Pin)) -> Self {
		Self { from, to, layout, pin, fit: false, v: [0.0; 4] }
	}

	/// A pane already on the stage going from `from` to `to`, its content
	/// riding its moving top-left corner (terminal text is anchored there).
	/// One that grows or only moves is laid out at its new place at once
	/// (its grid resizes once, as it sets off) and uncovered; one that
	/// shrinks travels its own box ([`Path::shrinks`]).
	const fn kept(from: Rect, to: Rect) -> Self {
		Self { from, to, layout: to, pin: (Pin::Start, Pin::Start), fit: true, v: [0.0; 4] }
	}

	/// A pane that stays and gives up room along either axis: its box
	/// travels ([`travel`]), its grid reflowing frame by frame as it gives
	/// way, so it lands at its size with no step.
	fn shrinks(&self) -> bool {
		self.fit && (self.from.w > self.to.w + EDGE_EPS || self.from.h > self.to.h + EDGE_EPS)
	}
}

/// What a pane's header shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Head {
	/// Program title or label.
	title:  String,
	/// Working directory as its place names it ([`Place::label`]), a
	/// browser block's site.
	cwd:    String,
	/// The directory's whole path ([`Place::path`]): the tooltip.
	path:   String,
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
	icon:    stencil_tern_icons::Icon,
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

/// What a remote program pane waits on from its host, shown over its body
/// (`.tn-wait`) until it comes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Wait {
	/// The host's name.
	host:   String,
	/// Its screen has not come yet: placeholder lines stand in for it.
	screen: bool,
	/// The host stopped answering: what the pane shows may be behind.
	link:   bool,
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
	/// `.tn-wait`, what it waits on from its host.
	wait:     NodeId,
	/// The floating control while its output is recorded ([`super::record`]).
	rec:      super::record::Pill,
	/// `.tn-body`, which a ripple distorts.
	inner:    NodeId,
	/// What shows its body.
	body:     BodyView,
	/// Views of its program's surfaces.
	surfaces: super::surface::Views,
	/// A developer crash cover when no live screen surface fills the pane.
	crash:    Option<Crash>,
	/// Bells already flashed.
	bells:    u32,
	/// Ends the ripple (and bell flash) under way.
	ripple:   Option<TimerId>,
	/// Agent turns already marked ([`finish`]).
	turns:    u32,
	/// Ends the finished turn's ring under way.
	finish:   Option<TimerId>,
	/// The header last shown.
	head:     Option<Head>,
	/// The card last shown.
	shown:    Option<Card>,
	/// What it last showed it waits on.
	waited:   Option<Wait>,
	/// Progress last shown (the bar mounts hidden: none).
	prog:     Option<(ProgressState, u8)>,
	/// The theme of its omp profile laid over its body ([`sync_profiles`]);
	/// `None`: the window's.
	profile:  Option<crate::themes::Variant>,
	/// What it draws over its grid for a tmux client in it.
	tmux:     super::tmux::Layer,
	/// Laid out at its place in its tab since it mounted: shown, or warmed
	/// up out of sight ([`Warming`]).
	warm:     bool,
}

/// A full-pane surface view, retired when Reload recovers it.
struct Crash {
	root: NodeId,
	view: stencil_surface::View,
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
	Git(Box<super::git::GitView>),
	/// A SQLite block's database.
	Sqlite(Box<super::sqlite::SqliteView>),
	/// A notebook block's cells and kernel.
	Notebook(Box<super::notebook::NotebookView>),
	/// A board block's lanes and cards.
	Board(Box<super::board::BoardView>),
	/// A canvas block's canvas.
	Canvas(Box<super::canvas::CanvasBlockView>),
	/// A profile block's flame graph.
	Profile(Box<super::profiler::ProfilerView>),
	/// A disassembler block's workspace.
	Disasm(Box<super::disasm::DisasmView>),
	/// A Carly block's conversation.
	Carly(Box<super::carly::block::CarlyView>),
	/// A chooser block's filter and block types.
	Chooser(Box<super::chooser::ChooserView>),
	/// A persistent Project Search & Replace block.
	Search(Box<super::search::SearchView>),
	/// A Files (Explorer/Finder) block.
	Explorer(Box<super::explorer::ExplorerView>),
	/// A Workplane's plane ([`super::workplane`]).
	Workplane(Box<super::workplane::WorkplaneView>),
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
	fn git(&self) -> Option<&super::git::GitView> {
		match self {
			Self::Git(git) => Some(git),
			_ => None,
		}
	}

	/// The git view, mutably.
	fn git_mut(&mut self) -> Option<&mut super::git::GitView> {
		match self {
			Self::Git(git) => Some(git),
			_ => None,
		}
	}

	/// The SQLite view.
	fn sqlite(&self) -> Option<&super::sqlite::SqliteView> {
		match self {
			Self::Sqlite(view) => Some(view),
			_ => None,
		}
	}

	/// The SQLite view, mutably.
	fn sqlite_mut(&mut self) -> Option<&mut super::sqlite::SqliteView> {
		match self {
			Self::Sqlite(view) => Some(view),
			_ => None,
		}
	}

	/// The notebook view.
	fn notebook(&self) -> Option<&super::notebook::NotebookView> {
		match self {
			Self::Notebook(view) => Some(view),
			_ => None,
		}
	}

	/// The notebook view, mutably.
	fn notebook_mut(&mut self) -> Option<&mut super::notebook::NotebookView> {
		match self {
			Self::Notebook(view) => Some(view),
			_ => None,
		}
	}

	/// The chooser view.
	fn chooser(&self) -> Option<&super::chooser::ChooserView> {
		match self {
			Self::Chooser(view) => Some(view),
			_ => None,
		}
	}

	/// The chooser view, mutably.
	fn chooser_mut(&mut self) -> Option<&mut super::chooser::ChooserView> {
		match self {
			Self::Chooser(view) => Some(view),
			_ => None,
		}
	}

	/// The search view.
	fn search(&self) -> Option<&super::search::SearchView> {
		match self {
			Self::Search(view) => Some(view),
			_ => None,
		}
	}

	/// The search view, mutably.
	fn search_mut(&mut self) -> Option<&mut super::search::SearchView> {
		match self {
			Self::Search(view) => Some(view),
			_ => None,
		}
	}

	/// The Files (Explorer) view.
	fn explorer(&self) -> Option<&super::explorer::ExplorerView> {
		match self {
			Self::Explorer(view) => Some(view),
			_ => None,
		}
	}

	/// The Files (Explorer) view, mutably.
	fn explorer_mut(&mut self) -> Option<&mut super::explorer::ExplorerView> {
		match self {
			Self::Explorer(view) => Some(view),
			_ => None,
		}
	}

	/// The Carly view.
	fn carly(&self) -> Option<&super::carly::block::CarlyView> {
		match self {
			Self::Carly(view) => Some(view),
			_ => None,
		}
	}

	/// The Carly view, mutably.
	fn carly_mut(&mut self) -> Option<&mut super::carly::block::CarlyView> {
		match self {
			Self::Carly(view) => Some(view),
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

	/// The canvas view.
	fn canvas(&self) -> Option<&super::canvas::CanvasBlockView> {
		match self {
			Self::Canvas(view) => Some(view),
			_ => None,
		}
	}

	/// The canvas view, mutably.
	fn canvas_mut(&mut self) -> Option<&mut super::canvas::CanvasBlockView> {
		match self {
			Self::Canvas(view) => Some(view),
			_ => None,
		}
	}

	/// The Workplane view.
	fn workplane(&self) -> Option<&super::workplane::WorkplaneView> {
		match self {
			Self::Workplane(view) => Some(view),
			_ => None,
		}
	}

	/// The Workplane view, mutably.
	fn workplane_mut(&mut self) -> Option<&mut super::workplane::WorkplaneView> {
		match self {
			Self::Workplane(view) => Some(view),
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

	/// The disassembler view.
	fn disasm(&self) -> Option<&super::disasm::DisasmView> {
		match self {
			Self::Disasm(view) => Some(view),
			_ => None,
		}
	}

	/// The disassembler view, mutably.
	fn disasm_mut(&mut self) -> Option<&mut super::disasm::DisasmView> {
		match self {
			Self::Disasm(view) => Some(view),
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
	/// The ratio the pointer moved it to since the last frame, which
	/// [`tick`] takes.
	to:    Option<f32>,
}

/// The mounted stage.
#[derive(Default)]
pub struct Stage {
	/// `.tn-stage`.
	root:       NodeId,
	/// Every pane of every tab.
	panes:      Vec<PaneView>,
	/// Counts window ticks independently of the document clock (which can
	/// be frozen). Only stages drawn inside this tick can satisfy its sync.
	ticks:      u64,
	in_tick:    bool,
	/// Index of [`Self::panes`] by pane id.
	pane_index: HashMap<u64, usize>,
	/// Divider grips by split id.
	dividers:   Vec<(u64, NodeId)>,
	/// A divider drag in progress.
	drag:       Option<Drag>,
	/// The arrangement last laid out.
	laid:       Option<Laid>,
	/// A rearrangement under way.
	motion:     Option<Motion>,
	/// A tab switch the stage still lags behind.
	lag:        Option<Lag>,
	/// The next tab switch's slide, as its cause set it up.
	heading:    Heading,
	/// The pane warming up out of sight.
	warming:    Option<Warming>,
	/// When the next warm-up may start (document ms).
	warm_at:    f64,
	/// The font settings the faces were last set from ([`sync_face`]).
	face:       Option<Faces>,
	/// The tab and pane focused at the last sync ([`hand_off_focus`]).
	focus:      Option<(u64, u64)>,
	/// Counts focus handoffs, so a finished one leaves a newer one's classes.
	handoffs:   u64,
	/// The pane a press just focused: its program's composer stays folded
	/// until the press ends ([`typed_in`]).
	pressed:    Option<u64>,
}

impl Stage {
	/// Opens the same-tick handoff from stage draws to the pane clocks.
	pub(super) const fn begin_tick(&mut self) {
		self.ticks += 1;
		self.in_tick = true;
	}

	/// The tick a stage draw can satisfy, never one from an earlier frame.
	pub(super) fn surface_tick(&self) -> Option<u64> {
		self.in_tick.then_some(self.ticks)
	}

	/// `.tn-stage`, the panes' positioning box.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Whether a divider is being dragged (panes follow it live).
	pub const fn dividing(&self) -> bool {
		self.drag.is_some()
	}

	/// The recording control of mounted pane view `id`.
	pub(super) fn record_pill(&mut self, id: u64) -> Option<&mut super::record::Pill> {
		self.pane_mut(id).map(|view| &mut view.rec)
	}

	/// Mounted pane view `id` in O(1).
	fn pane(&self, id: u64) -> Option<&PaneView> {
		self.pane_index.get(&id).and_then(|&i| self.panes.get(i))
	}

	/// Mounted pane view `id`, mutably, in O(1).
	fn pane_mut(&mut self, id: u64) -> Option<&mut PaneView> {
		self
			.pane_index
			.get(&id)
			.copied()
			.and_then(|i| self.panes.get_mut(i))
	}

	/// Appends `view` and records its index in [`Self::pane_index`].
	fn push_pane(&mut self, view: PaneView) {
		let idx = self.panes.len();
		self.pane_index.insert(view.id, idx);
		self.panes.push(view);
	}

	/// Retains panes matching `f`, rebuilding [`Self::pane_index`] if any were
	/// dropped.
	fn retain_panes(&mut self, f: impl FnMut(&PaneView) -> bool) {
		let before = self.panes.len();
		self.panes.retain(f);
		if self.panes.len() != before {
			self.pane_index.clear();
			for (i, v) in self.panes.iter().enumerate() {
				self.pane_index.insert(v.id, i);
			}
		}
	}

	/// Pane `id`'s grid, or tmux pane mirror `id`'s overlay grid
	/// ([`super::tmux`]).
	pub fn grid_mut(&mut self, id: u64) -> Option<&mut Grid> {
		match self.pane_index.get(&id).copied() {
			Some(at) => self.panes[at].body.grid_mut(),
			None => self.panes.iter_mut().find_map(|v| v.tmux.grid_mut(id)),
		}
	}

	/// The panes whose grid holds typing for its program
	/// ([`Grid::holds`]).
	pub fn holding(&self) -> impl Iterator<Item = u64> + '_ {
		self
			.panes
			.iter()
			.filter(|v| v.body.grid().is_some_and(Grid::holds))
			.map(|v| v.id)
	}

	/// Pane `id`'s grid, or tmux pane mirror `id`'s overlay grid.
	pub fn grid(&self, id: u64) -> Option<&Grid> {
		match self.pane(id) {
			Some(v) => v.body.grid(),
			None => self.panes.iter().find_map(|v| v.tmux.grid(id)),
		}
	}

	/// Shows only the top `h` px of pane `id`, or all of it with `None`
	/// ([`Grid::set_shown`]: the quick terminal's Summon card, shorter than
	/// the pane its chat runs in). A move fits the pane again this frame.
	/// True when it moved.
	pub fn show_top(&mut self, id: u64, h: Option<f32>) -> bool {
		let Some(&at) = self.pane_index.get(&id) else {
			return false;
		};
		let view = &mut self.panes[at];
		let moved = view.body.grid_mut().is_some_and(|g| g.set_shown(h));
		if moved {
			view.surfaces.clear_fit();
		}
		moved
	}

	/// Room that pane `id`'s open program controls need.
	pub fn float_height(&self, ui: &stencil_ui::Ui<Tern>, id: u64) -> Option<f32> {
		self.pane(id).and_then(|v| v.surfaces.float_height(ui))
	}

	/// Pane `id`'s caret (viewport px): its program's focused surface
	/// editor's (omp's composer, drawn natively while the program hides the
	/// terminal cursor), else the terminal cursor's cell; `None` while
	/// neither shows. Glance `PiPs` and the parked pile fade out of its way
	/// ([`super::pip::typed`], [`super::park::dodge`]).
	pub fn caret(
		&self,
		ui: &mut stencil_ui::Ui<Tern>,
		id: u64,
		term: &Terminal,
	) -> Option<gfx::Rect> {
		let editor = self
			.surfaces(id)
			.and_then(|v| v.live(term))
			.and_then(|v| v.caret(ui));
		if let Some(el) = editor {
			return Some(ui.rect(el));
		}
		let (row, col) = term.screen().cursor()?;
		self.grid(id)?.cell_rect(ui, row, col, 1)
	}

	/// Browser block `id`'s view.
	pub fn web(&self, id: u64) -> Option<&BrowserView> {
		self.pane(id).and_then(|v| v.body.web())
	}

	/// Browser block `id`'s view.
	pub fn web_mut(&mut self, id: u64) -> Option<&mut BrowserView> {
		self.pane_mut(id).and_then(|v| v.body.web_mut())
	}

	/// Every browser block's view with its block's id.
	pub fn webs(&self) -> impl Iterator<Item = (u64, &BrowserView)> {
		self
			.panes
			.iter()
			.filter_map(|v| Some((v.id, v.body.web()?)))
	}

	/// Every browser block's view.
	pub fn webs_mut(&mut self) -> impl Iterator<Item = &mut BrowserView> {
		self.panes.iter_mut().filter_map(|v| v.body.web_mut())
	}

	/// File block `id`'s view.
	pub fn file(&self, id: u64) -> Option<&FileView> {
		self.pane(id).and_then(|v| v.body.file())
	}

	/// File block `id`'s view.
	pub fn file_mut(&mut self, id: u64) -> Option<&mut FileView> {
		self.pane_mut(id).and_then(|v| v.body.file_mut())
	}

	/// Every terminal grid with its pane's id and root (`.tn-pane`).
	pub fn grids_mut(&mut self) -> impl Iterator<Item = (u64, NodeId, &mut Grid)> {
		self
			.panes
			.iter_mut()
			.filter_map(|v| Some((v.id, v.root, v.body.grid_mut()?)))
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
		self.pane(id).and_then(|v| v.body.procs())
	}

	/// Task-manager block `id`'s view.
	pub fn procs_mut(&mut self, id: u64) -> Option<&mut super::procs::ProcsView> {
		self.pane_mut(id).and_then(|v| v.body.procs_mut())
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
		self.pane(id).and_then(|v| v.body.screen())
	}

	/// Screen block `id`'s view, mutably.
	pub fn screen_mut(&mut self, id: u64) -> Option<&mut super::screen::ScreenView> {
		self.pane_mut(id).and_then(|v| v.body.screen_mut())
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
	pub fn git(&self, id: u64) -> Option<&super::git::GitView> {
		self.pane(id).and_then(|v| v.body.git())
	}

	/// Git block `id`'s view, mutably.
	pub fn git_mut(&mut self, id: u64) -> Option<&mut super::git::GitView> {
		self.pane_mut(id).and_then(|v| v.body.git_mut())
	}

	/// Every git block's view, mutably.
	pub fn gits_mut(&mut self) -> impl Iterator<Item = &mut super::git::GitView> {
		self.panes.iter_mut().filter_map(|v| v.body.git_mut())
	}

	/// Every git block's view with its block's id, in mount order.
	pub fn gits(&self) -> impl Iterator<Item = (u64, &super::git::GitView)> {
		self
			.panes
			.iter()
			.filter_map(|v| Some((v.id, v.body.git()?)))
	}

	/// SQLite block `id`'s view.
	pub fn sqlite(&self, id: u64) -> Option<&super::sqlite::SqliteView> {
		self.pane(id).and_then(|v| v.body.sqlite())
	}

	/// SQLite block `id`'s view, mutably.
	pub fn sqlite_mut(&mut self, id: u64) -> Option<&mut super::sqlite::SqliteView> {
		self.pane_mut(id).and_then(|v| v.body.sqlite_mut())
	}

	/// Every SQLite block's view.
	pub fn sqlite_views(&mut self) -> impl Iterator<Item = &mut super::sqlite::SqliteView> {
		self.panes.iter_mut().filter_map(|v| v.body.sqlite_mut())
	}

	/// Every SQLite block's view.
	pub fn sqlite_views_ref(&self) -> impl Iterator<Item = &super::sqlite::SqliteView> {
		self.panes.iter().filter_map(|v| v.body.sqlite())
	}

	/// Notebook block `id`'s view.
	pub fn notebook(&self, id: u64) -> Option<&super::notebook::NotebookView> {
		self.pane(id).and_then(|v| v.body.notebook())
	}

	/// Notebook block `id`'s view, mutably.
	pub fn notebook_mut(&mut self, id: u64) -> Option<&mut super::notebook::NotebookView> {
		self.pane_mut(id).and_then(|v| v.body.notebook_mut())
	}

	/// Every notebook block's view.
	pub fn notebook_views(&mut self) -> impl Iterator<Item = &mut super::notebook::NotebookView> {
		self.panes.iter_mut().filter_map(|v| v.body.notebook_mut())
	}

	/// Every notebook block's view.
	pub fn notebook_views_ref(&self) -> impl Iterator<Item = &super::notebook::NotebookView> {
		self.panes.iter().filter_map(|v| v.body.notebook())
	}

	/// Board block `id`'s view.
	pub fn board(&self, id: u64) -> Option<&super::board::BoardView> {
		self.pane(id).and_then(|v| v.body.board())
	}

	/// Board block `id`'s view, mutably.
	pub fn board_mut(&mut self, id: u64) -> Option<&mut super::board::BoardView> {
		self.pane_mut(id).and_then(|v| v.body.board_mut())
	}

	/// Every board block's view.
	pub fn board_views(&mut self) -> impl Iterator<Item = &mut super::board::BoardView> {
		self.panes.iter_mut().filter_map(|v| v.body.board_mut())
	}

	/// Every board block's view.
	pub fn board_views_ref(&self) -> impl Iterator<Item = &super::board::BoardView> {
		self.panes.iter().filter_map(|v| v.body.board())
	}

	/// Chooser block `id`'s view.
	pub fn chooser(&self, id: u64) -> Option<&super::chooser::ChooserView> {
		self.pane(id).and_then(|v| v.body.chooser())
	}

	/// Chooser block `id`'s view, mutably.
	pub fn chooser_mut(&mut self, id: u64) -> Option<&mut super::chooser::ChooserView> {
		self.pane_mut(id).and_then(|v| v.body.chooser_mut())
	}

	/// Project Search block `id`'s view.
	pub fn search(&self, id: u64) -> Option<&super::search::SearchView> {
		self.pane(id).and_then(|v| v.body.search())
	}

	/// Project Search block `id`'s view, mutably.
	pub fn search_mut(&mut self, id: u64) -> Option<&mut super::search::SearchView> {
		self.pane_mut(id).and_then(|v| v.body.search_mut())
	}

	/// All mounted Project Search views.
	pub fn search_views_ref(&self) -> impl Iterator<Item = &super::search::SearchView> {
		self.panes.iter().filter_map(|v| v.body.search())
	}

	/// Files (Explorer) block `id`'s view.
	pub fn explorer(&self, id: u64) -> Option<&super::explorer::ExplorerView> {
		self.pane(id).and_then(|v| v.body.explorer())
	}

	/// Files (Explorer) block `id`'s view, mutably.
	pub fn explorer_mut(&mut self, id: u64) -> Option<&mut super::explorer::ExplorerView> {
		self.pane_mut(id).and_then(|v| v.body.explorer_mut())
	}

	/// All mounted Files (Explorer) views, mutably.
	pub fn explorer_views(&mut self) -> impl Iterator<Item = &mut super::explorer::ExplorerView> {
		self.panes.iter_mut().filter_map(|v| v.body.explorer_mut())
	}

	/// Carly block `id`'s view.
	pub fn carly(&self, id: u64) -> Option<&super::carly::block::CarlyView> {
		self.pane(id).and_then(|v| v.body.carly())
	}

	/// Carly block `id`'s view, mutably.
	pub fn carly_mut(&mut self, id: u64) -> Option<&mut super::carly::block::CarlyView> {
		self.pane_mut(id).and_then(|v| v.body.carly_mut())
	}

	/// Every Carly block's view.
	pub fn carly_views(&mut self) -> impl Iterator<Item = &mut super::carly::block::CarlyView> {
		self.panes.iter_mut().filter_map(|v| v.body.carly_mut())
	}

	/// Every Carly block's view.
	pub fn carly_views_ref(&self) -> impl Iterator<Item = &super::carly::block::CarlyView> {
		self.panes.iter().filter_map(|v| v.body.carly())
	}

	/// Canvas block `id`'s view.
	pub fn canvas(&self, id: u64) -> Option<&super::canvas::CanvasBlockView> {
		self.pane(id).and_then(|v| v.body.canvas())
	}

	/// Canvas block `id`'s view, mutably.
	pub fn canvas_mut(&mut self, id: u64) -> Option<&mut super::canvas::CanvasBlockView> {
		self.pane_mut(id).and_then(|v| v.body.canvas_mut())
	}

	/// Every canvas block's view.
	pub fn canvas_views(&mut self) -> impl Iterator<Item = &mut super::canvas::CanvasBlockView> {
		self.panes.iter_mut().filter_map(|v| v.body.canvas_mut())
	}

	/// Every canvas block's view.
	pub fn canvas_views_ref(&self) -> impl Iterator<Item = &super::canvas::CanvasBlockView> {
		self.panes.iter().filter_map(|v| v.body.canvas())
	}

	/// Workplane `id`'s view.
	pub fn workplane(&self, id: u64) -> Option<&super::workplane::WorkplaneView> {
		self.pane(id).and_then(|v| v.body.workplane())
	}

	/// Workplane `id`'s view, mutably.
	pub fn workplane_mut(&mut self, id: u64) -> Option<&mut super::workplane::WorkplaneView> {
		self.pane_mut(id).and_then(|v| v.body.workplane_mut())
	}

	/// The panes showing a Workplane.
	pub fn workplanes(&self) -> Vec<u64> {
		self
			.panes
			.iter()
			.filter(|v| v.body.workplane().is_some())
			.map(|v| v.id)
			.collect()
	}

	/// Profile block `id`'s view.
	pub fn profiler(&self, id: u64) -> Option<&super::profiler::ProfilerView> {
		self.pane(id).and_then(|v| v.body.profiler())
	}

	/// Profile block `id`'s view, mutably.
	pub fn profiler_mut(&mut self, id: u64) -> Option<&mut super::profiler::ProfilerView> {
		self.pane_mut(id).and_then(|v| v.body.profiler_mut())
	}

	/// Every profile block's view.
	pub fn profiler_views(&mut self) -> impl Iterator<Item = &mut super::profiler::ProfilerView> {
		self.panes.iter_mut().filter_map(|v| v.body.profiler_mut())
	}

	/// Every profile block's view.
	pub fn profiler_views_ref(&self) -> impl Iterator<Item = &super::profiler::ProfilerView> {
		self.panes.iter().filter_map(|v| v.body.profiler())
	}

	/// Disassembler block `id`'s view.
	pub fn disasm(&self, id: u64) -> Option<&super::disasm::DisasmView> {
		self.pane(id).and_then(|v| v.body.disasm())
	}

	/// Disassembler block `id`'s view, mutably.
	pub fn disasm_mut(&mut self, id: u64) -> Option<&mut super::disasm::DisasmView> {
		self.pane_mut(id).and_then(|v| v.body.disasm_mut())
	}

	/// Every disassembler block's view.
	pub fn disasm_views(&mut self) -> impl Iterator<Item = &mut super::disasm::DisasmView> {
		self.panes.iter_mut().filter_map(|v| v.body.disasm_mut())
	}

	/// Every disassembler block's view.
	pub fn disasm_views_ref(&self) -> impl Iterator<Item = &super::disasm::DisasmView> {
		self.panes.iter().filter_map(|v| v.body.disasm())
	}

	/// Pane `id`'s surface views, or tmux pane mirror `id`'s overlay's.
	pub fn surfaces(&self, id: u64) -> Option<&super::surface::Views> {
		match self.pane(id) {
			Some(v) => Some(&v.surfaces),
			None => self.panes.iter().find_map(|v| v.tmux.surfaces(id)),
		}
	}

	/// Pane `id`'s grid with its surface views, or tmux pane mirror `id`'s
	/// overlay's.
	pub fn surfaces_mut(&mut self, id: u64) -> Option<(&mut Grid, &mut super::surface::Views)> {
		match self.pane_index.get(&id).copied() {
			Some(at) => {
				let v = &mut self.panes[at];
				Some((v.body.grid_mut()?, &mut v.surfaces))
			},
			None => self.panes.iter_mut().find_map(|v| v.tmux.surfaces_mut(id)),
		}
	}

	/// The tab the stage shows and its panes' places (fractions of the
	/// stage), as last laid out; the thumbnails take its still from them.
	pub fn laid(&self) -> Option<(u64, &[(u64, Rect)])> {
		self.laid.as_ref().map(|l| (l.tab, l.panes.as_slice()))
	}

	/// Pane `id`'s crashed page that fills it: its screen surface's, or the
	/// cover of a developer crash ([`crash_pane`]).
	pub(super) fn crash_page(&self, id: u64) -> Option<&stencil_surface::View> {
		let v = self.pane(id)?;
		v.crash
			.as_ref()
			.map(|cover| &cover.view)
			.filter(|view| view.crashed())
			.or_else(|| v.surfaces.crashed_screen())
	}

	/// Pane `id`'s `.tn-pane`.
	pub fn pane_root(&self, id: u64) -> Option<NodeId> {
		self.pane(id).map(|v| v.root)
	}

	/// Pane `id`'s `.tn-pane` and `.tn-body` when its body draws no
	/// terminal grid (a native block: git, file, browser, …): thumbnails
	/// show a still of that body.
	pub fn native_body(&self, id: u64) -> Option<(NodeId, NodeId)> {
		self
			.pane(id)
			.filter(|v| v.body.grid().is_none())
			.map(|v| (v.root, v.inner))
	}
}

/// How far in, ms, the CSS animations inside a parked pane laid out for a
/// still (`.tn-pane.off.still`, stage.css) run: what arrived shows as arrived.
const STILL_DELAY_MS: f64 = -60_000.0;

/// Retimes CSS animations inside pane view `root` after a class change.
///
/// Out of sight, stills run as arrived, as `animation-delay: -60s
/// !important` on descendants would, without restyling every element.
/// Parked panes keep this offset between recordings; only `.pk-capture`,
/// the root's offscreen layout, changes for each face.
pub fn retime_still(ui: &mut stencil_ui::Document, root: NodeId) {
	let parked = ui.has_class(root, "off")
		&& (ui.has_class(root, "pk-parked")
			|| ui.has_class(root, "still")
			|| ui.has_class(root, "pk-capture"));
	ui.retime_subtree(root, parked.then_some(STILL_DELAY_MS));
}

/// Mounts the stage and its empty state into the panel.
pub fn mount(app: &mut Tern) {
	let panel = app.regions.panel;
	let ui = &mut app.ui;
	let r = ui!(ui, panel => <div class="tn-stage"></div>);
	let empty = Empty::<Tern>::default()
		.icon(Icon::Tern)
		.title(tr!("stage.stage.no_terminals_open"))
		.body(tr!("stage.stage.every_tab_closed_open_one_to_start"))
		.skin(stencil_kit::EmptySkin {
			root: "tn-empty",
			icon: "tn-ring",
			title: "tn-empty-t",
			body: "tn-empty-s",
			..Default::default()
		})
		.mount(ui, r.root);
	ui!(ui, empty.actions =>
		<button class="btn accent" on:click={|app: &mut Tern, _| { app.session.new_tab(); app.render(); }}>
			<i:plus/>{tr!("stage.stage.new_tab")}<Kbds keys={&Command::NewTab.keys()}/>
		</button>
	);
	app.stage.root = r.root;
	ui.observe_size(r.root, resized);
	super::workplane::attach(ui, r.root);
	let body = ui.body();
	ui.on_capture(body, EventKind::PointerDown, edge_bar);
}

/// Widest strip between a pane's scrollbar and the window's right edge that
/// still counts as the bar (px): the layout's inset around the panes.
const EDGE_BAR_REACH: f32 = 16.0;

/// A mouse press between a pane's scrollbar and the window's right edge
/// (the pointer flung to the screen's edge, past the panel) presses the bar
/// at its height, as in a browser filling the screen: the drag holds the
/// thumb, a press beside it pages. Right of the bar there is only the pane's
/// edge and the window's.
fn edge_bar(app: &mut Tern, ev: &mut Event) {
	if ev.button != stencil_ui::PointerButton::Primary
		|| ev.pointer.kind != stencil_ui::PointerType::Mouse
	{
		return;
	}
	let Tern { ui, stage, regions, .. } = app;
	let edge = ui.viewport.w;
	// On the window's or the stage's own edge, or a pane's: not on what
	// floats over them (a toast, a sheet).
	let bare = [ui.body(), regions.panel, stage.root].contains(&ev.target)
		|| ui
			.inclusive_ancestors(ev.target)
			.any(|a| stage.panes.iter().any(|v| v.root == a));
	if ev.x < edge - EDGE_BAR_REACH || !bare {
		return;
	}
	let pane = stage.panes.iter().find_map(|v| {
		let bar = v.body.grid()?.bar();
		let r = ui.rect_now(bar);
		(ui.has_class(bar, "has")
			&& (edge - EDGE_BAR_REACH..=ev.x).contains(&r.right())
			&& (r.y..r.bottom()).contains(&ev.y))
		.then_some(v.id)
	});
	if let Some(id) = pane {
		stencil_termview::bar_down(app, id, ev);
	}
}

/// The stage resized (its size observer, [`stencil_ui::Ui::observe_size`]):
/// the session keeps its size (while it has one), an open overview lays out
/// for it ([`super::peek::stage_resized`]), the pile of parked panes
/// follows ([`super::park::stage_resized`]), the settings window takes
/// or gives up its column of pages ([`super::prefs::stage_resized`]) and
/// the Files pane pushes the stage or floats over it as the window's width
/// asks ([`super::files::stage_resized`]).
fn resized(app: &mut Tern, _: NodeId, size: stencil_ui::gfx::Size) {
	if size.w > 0.0 && size.h > 0.0 {
		app.session.stage_size = size;
	}
	super::peek::stage_resized(app, size);
	super::park::stage_resized(app, size);
	super::prefs::stage_resized(app);
	super::files::stage_resized(app);
}

/// The font settings [`sync_face`] applies: Font and its bold, italic and
/// bold italic variants (in [`FontStyle::ALL`] order), Font weight, Thicken
/// text, UI font and Code font.
struct Faces {
	grid:           [String; 4],
	weight:         u16,
	thicken:        Option<u8>,
	editor_thicken: u8,
	ui:             String,
	code:           String,
}

impl Faces {
	/// The font settings of `s`.
	fn of(s: &Settings) -> Self {
		Self {
			grid:           FontStyle::ALL.map(|style| style.typed(s).to_owned()),
			weight:         s.font_weight,
			thicken:        Self::thickening(s),
			editor_thicken: s.files.font_thicken,
			ui:             s.ui_font.clone(),
			code:           s.code_font.clone(),
		}
	}

	/// The strength the grid's text thickens by in `s`, if it does.
	fn thickening(s: &Settings) -> Option<u8> {
		s.font_thicken.then_some(s.font_thicken_strength)
	}

	/// Whether these are the font settings of `s`, compared without
	/// allocating (every output render asks).
	fn is(&self, s: &Settings) -> bool {
		self.weight == s.font_weight
			&& self.thicken == Self::thickening(s)
			&& self.editor_thicken == s.files.font_thicken
			&& self.ui == s.ui_font
			&& self.code == s.code_font
			&& FontStyle::ALL
				.into_iter()
				.zip(&self.grid)
				.all(|(style, grid)| grid == style.typed(s))
	}
}

/// Sets the grid face (`--tv-font`: the Font setting's families, then the
/// built-in ones), the bold, italic and bold italic fonts' families
/// (`--tv-font-bold` and so on, which the grid tries ahead of `--tv-font`;
/// unset while empty), weight (`--tv-weight`) and thickening
/// (`--tv-thicken`, unset while off) on the stage, the tab overview and the
/// parked panes' hand, and the interface's faces
/// (`--sans`, the UI font; `--mono`, the Code font, else the built-in
/// face) on the document, with
/// `--code-font` ahead of `--tv-font` in embedded code views. File editors
/// use the Code font or the stock mono stack, never a custom grid face.
fn sync_face(app: &mut Tern) {
	let s = &app.session.settings;
	if app.stage.face.as_ref().is_some_and(|face| face.is(s)) {
		return;
	}
	let faces = Faces::of(s);
	let css = FontStyle::ALL.map(|face| match face {
		FontStyle::Regular => profile::font_family(face.typed(s)),
		_ => quoted_families(face.typed(s)),
	});
	let mono = profile::font_list(&faces.code, profile::MONO_FAMILY);
	let sans = profile::font_list(&faces.ui, profile::SANS_FAMILY);
	for root in [app.stage.root, app.peek.root(), app.park.root()] {
		let mut style = app.ui.style(root);
		for (face, css) in FontStyle::ALL.into_iter().zip(&css) {
			if css.is_empty() {
				style.clear_var(face.var());
			} else {
				style.var(face.var(), css);
			}
		}
		style.var("--tv-weight", u32::from(faces.weight));
		if let Some(strength) = faces.thicken {
			style.var("--tv-thicken", u32::from(strength));
		} else {
			style.clear_var("--tv-thicken");
		}
	}
	let named = !quoted_families(&faces.code).is_empty();
	let html = app.ui.root();
	let mut style = app.ui.style(html);
	style.var("--sans", &sans).var("--mono", &mono);
	style.var(
		"--tn-editor-font",
		if named {
			mono.as_str()
		} else {
			profile::FONT_FAMILY
		},
	);
	#[cfg(target_os = "macos")]
	if faces.editor_thicken == 0 {
		style.clear_var("--tn-editor-thicken");
	} else {
		style.var("--tn-editor-thicken", u32::from(faces.editor_thicken));
	}
	if named {
		style.var("--code-font", &mono);
	} else {
		style.clear_var("--code-font");
	}
	app.stage.face = Some(faces);
	// The host's faces for what the tab's fonts lack follow the settings.
	#[cfg(wasm)]
	crate::web::fonts::follow_settings(app);
}

/// [`mount_pane`], leaving pane `id` out when its view panics as it opens
/// (a safe start, [`crate::unwind`]): what it mounted goes, and the session
/// skips the pane ([`Session::skip_pane`]) and says so; the other panes
/// open as usual.
fn mount_isolated(app: &mut Tern, id: u64) {
	let root = app.stage.root;
	let before = app.ui.children(root).to_vec();
	// AssertUnwindSafe: `mount_pane` pushes the pane's view last, so a
	// panic leaves no half-built view, only nodes under the stage root
	// (removed below) and the pane, which the session then leaves out.
	let mount = std::panic::AssertUnwindSafe(|| mount_pane(app, id));
	if crate::unwind::isolate("mount", id, mount).is_some() {
		return;
	}
	let partial: Vec<NodeId> = app
		.ui
		.children(root)
		.iter()
		.copied()
		.filter(|node| !before.contains(node))
		.collect();
	for node in partial {
		app.ui.remove(node);
	}
	app.session.skip_pane(id);
}

/// Mounts pane `id`'s view: a terminal grid, a browser block's toolbar
/// and page area, a file block's file view or a task-manager block's table.
fn mount_pane(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("pane_mount", id).entered();
	tracing::debug!(id, "pane view opened");
	let root = app.stage.root;
	let tabs = app.session.pane(id).and_then(|p| p.tabs().cloned());
	let procs = app.session.pane(id).and_then(|p| p.procs().copied());
	let screen = app.session.pane(id).and_then(|p| p.screen().cloned());
	let git = app.session.pane(id).and_then(|p| p.git().cloned());
	let sqlite = app.session.pane(id).and_then(|p| p.sqlite().cloned());
	let notebook = app.session.pane(id).and_then(|p| p.notebook().cloned());
	let board = app.session.pane(id).and_then(|p| p.board().cloned());
	let canvas = app.session.pane(id).and_then(|p| p.canvas().cloned());
	let profiled = app.session.pane(id).and_then(|p| p.profile().cloned());
	let disasm = app.session.pane(id).and_then(|p| p.disasm().cloned());
	let carly = app.session.pane(id).is_some_and(Pane::is_carly);
	let workplane = app.session.pane(id).and_then(|p| p.workplane().copied());
	let chooser = app
		.session
		.pane(id)
		.is_some_and(Pane::is_chooser)
		.then(|| super::chooser::entries(app));
	let search = app.session.pane(id).and_then(|p| {
		let block = p.search()?.clone();
		Some((crate::session::hosts::host_of(p.id), p.dir.path.clone(), block))
	});
	let explorer = app.session.pane(id).and_then(|p| p.explorer().cloned());
	let canvas_seed = super::canvas::seed(app, id);
	let file = app
		.session
		.pane(id)
		.and_then(|p| p.file())
		.map(|b| (b.kind, b.mode, b.glyph().icon()));
	let rendered = app.session.settings.files.markdown_rendered;
	let waker = stencil_editor::EditorHost::waker(app);
	let ui = &mut app.ui;
	let r = ui!(ui, root =>
		<section class="tn-pane off" aria-label={tr!("stage.stage.shell_block")}>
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
				<button class="icon-btn tn-hb tn-split" title={Command::SplitRight.title()} aria-label={tr!("stage.stage.split_right")}
					on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
					on:click={move |app: &mut Tern, _| { app.session.focus(id); Command::SplitRight.run(app); }}><i:split/></button>
				<button class="icon-btn tn-hb tn-split" title={Command::SplitDown.title()} aria-label={tr!("stage.stage.split_down")}
					on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
					on:click={move |app: &mut Tern, _| { app.session.focus(id); Command::SplitDown.run(app); }}><i:split-down/></button>
				<button ref=pipb class="icon-btn tn-hb tn-pipb" title={Command::Pip.title()} aria-label={tr!("stage.stage.picture_in_picture")}
					data-tip-side="above"
					on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
					on:click={move |app: &mut Tern, _| { app.session.focus(id); Command::Pip.run(app); }}><i:pip/></button>
				<button ref=zoom class="icon-btn tn-hb tn-zoomb" title={Command::Zoom.title()} aria-label={tr!("stage.stage.zoom_block")}
					data-tip-side="above"
					on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
					on:click={move |app: &mut Tern, _| { app.session.focus(id); Command::Zoom.run(app); }}><i:expand/></button>
				<button class="icon-btn tn-hb tn-close" title={Command::ClosePane.title()} aria-label={tr!("stage.stage.close_block")}
					on:pointerdown={|_app: &mut Tern, ev| ev.stop()}
					on:click={move |app: &mut Tern, _| { super::guard::close(app, super::guard::Target::Pane(id)); }}><i:x/></button>
			</header>
			<div ref=body class="tn-body"/>
		</section>
	);
	// Its own retained fragment: output in one pane re-records that pane
	// alone, and previews draw its recordings. Retained tabs need no
	// descendant style work until they are shown.
	ui.set_retention(r.root, Retention {
		recording: Recording::Fragment,
		styling:   Styling::Deferred,
	});
	// The grid (or page, or file) first: the card and the veil stack over
	// it.
	let body = if let Some(tabs) = tabs {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Globe, ui, r.glyph);
		ui.add_class(r.root, "web");
		let view = super::browser::mount(ui, r.body, id, tabs);
		let close = ui!(ui, view.toolbar() =>
			<button class="icon-btn kit-web-btn" title={Command::ClosePane.title()} aria-label={tr!("stage.stage.close_block")}><i:x/></button>
		);
		closes(ui, close.root, id);
		BodyView::Web(Box::new(view))
	} else if let Some((kind, mode, icon)) = file {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(icon, ui, r.glyph);
		ui.add_class(r.root, "file");
		let mut view = FileView::mount(ui, r.body, id, kind, mode, rendered, waker);
		let close = view.add_close(ui, &Command::ClosePane.title());
		closes(ui, close, id);
		BodyView::File(Box::new(view))
	} else if let Some(block) = procs {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Activity, ui, r.glyph);
		ui.add_class(r.root, "procs");
		BodyView::Procs(Box::new(super::procs::mount(ui, r.body, id, block)))
	} else if let Some(block) = screen {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Monitor, ui, r.glyph);
		ui.add_class(r.root, "screen");
		BodyView::Screen(Box::new(super::screen::mount(ui, r.body, id, &block)))
	} else if let Some(block) = git {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Branch, ui, r.glyph);
		ui.add_class(r.root, "git");
		mount_git(ui, r.body, id, block)
	} else if let Some(block) = sqlite {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Database, ui, r.glyph);
		ui.add_class(r.root, "sqlite");
		// A block like any other: its toolbar (location, area switch,
		// actions) is the top row of its body, as a git or file block's;
		// the pane header follows Preferences › Panes.
		BodyView::Sqlite(Box::new(super::sqlite::mount(ui, r.body, id, &block)))
	} else if let Some(block) = notebook {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::AppPython, ui, r.glyph);
		ui.add_class(r.root, "notebook");
		BodyView::Notebook(Box::new(super::notebook::mount(ui, r.body, id, &block)))
	} else if let Some(block) = board {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Kanban, ui, r.glyph);
		ui.add_class(r.root, "board");
		BodyView::Board(Box::new(super::board::mount(ui, r.body, id, &block)))
	} else if let Some(block) = canvas {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Sketch, ui, r.glyph);
		ui.add_class(r.root, "canvas");
		BodyView::Canvas(Box::new(super::canvas::mount(ui, r.body, id, &block, canvas_seed)))
	} else if let Some(block) = profiled {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Flame, ui, r.glyph);
		ui.add_class(r.root, "profile");
		BodyView::Profile(Box::new(super::profiler::mount(ui, r.body, id, &block)))
	} else if let Some(block) = disasm {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Cpu, ui, r.glyph);
		ui.add_class(r.root, "disasm");
		BodyView::Disasm(Box::new(super::disasm::mount(ui, r.body, id, &block)))
	} else if carly {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Message, ui, r.glyph);
		ui.add_class(r.root, "carly");
		BodyView::Carly(Box::new(super::carly::block::mount(ui, r.body, id)))
	} else if let Some(block) = workplane {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Diagram, ui, r.glyph);
		ui.add_class(r.root, "workplane");
		BodyView::Workplane(Box::new(super::workplane::mount(ui, root, r.body, id, &block)))
	} else if let Some(entries) = chooser {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Plus, ui, r.glyph);
		ui.add_class(r.root, "chooser");
		BodyView::Chooser(Box::new(super::chooser::mount(ui, r.body, id, entries)))
	} else if let Some((host, dir, block)) = search {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Search, ui, r.glyph);
		ui.add_class(r.root, "search");
		BodyView::Search(Box::new(super::search::mount(ui, r.body, id, host, dir, &block)))
	} else if let Some(block) = explorer {
		ui.clear_children(r.glyph);
		Component::<Tern>::mount(stencil_tern_icons::Icon::Folder, ui, r.glyph);
		ui.add_class(r.root, "explorer");
		BodyView::Explorer(Box::new(super::explorer::mount(ui, r.body, id, &block)))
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
		// The lock chip while Secure Keyboard Entry is on
		// (`.tn-pane.secure`, [`super::secure`]); a click opens its settings.
		// Not focusable, so the keys stay with the password prompt.
		ui!(ui, r.body =>
			<span class="tn-secure" role="button" title={super::secure::badge()}
				aria-label={super::secure::badge()} on:click={super::secure::open_settings}>
				<span class="tn-secure-bloom" aria-hidden="true"><span class="tn-secure-band"/></span>
				<span class="tn-secure-ring" aria-hidden="true"/>
				<i:lock/>
			</span>
		);
		BodyView::Grid(Box::new(grid))
	};
	let card = ui!(ui, r.body => <div class="tn-card-host"/>).root;
	let wait = ui!(ui, r.body => <div class="tn-wait"/>).root;
	let rec = super::record::Pill::mount(ui, r.body);
	// The unfocused wash and the zoom ring of a pane filling the stage
	// (`.tn-pane.zoomed`, stage.css) are decoration a web page drawn above
	// the window hides: they neither cover the page nor take its pointer.
	let veil = ui!(ui, r.body => <div class="tn-veil"/>).root;
	ui.set_native_decor(veil, true);
	let ring = ui!(ui, r.body => <div class="tn-zoomring" aria-hidden="true"/>).root;
	ui.set_native_decor(ring, true);
	// In the body, so the bar spans and clips to the content's rounded box
	// in every layout.
	let progress = ui!(ui, r.body => <div class="tn-prog"/>).root;
	// Whatever happens in the body makes this the focused pane, whichever
	// block it shows: a press (in the capture phase, so no handler in the
	// block can keep it), keyboard focus moving in, or a web view in it
	// taking focus (a click into a page, which the native view keeps from
	// the document).
	ui.on_capture(r.body, EventKind::PointerDown, move |app: &mut Tern, _| {
		app.stage.pressed = (app.session.focus_id() != Some(id)).then_some(id);
		claim(app, id);
	});
	// The press that focused the pane ended: its composer unfolds. The
	// release's click target is already hit-tested.
	for kind in [EventKind::PointerUp, EventKind::PointerCancel] {
		ui.on_capture(r.body, kind, move |app: &mut Tern, _| {
			if app.stage.pressed.take() == Some(id) {
				app.render();
			}
		});
	}
	// Only focus still there claims: a FocusIn queued before a later focus
	// change (stage::sync following the session) would claim back a pane
	// focus already left, and the two would trade focus forever.
	ui.on_capture(r.body, EventKind::FocusIn, move |app: &mut Tern, ev| {
		if app.ui.focused() == Some(ev.target) {
			claim(app, id);
		}
	});
	ui.on_capture(r.body, EventKind::Native, move |app: &mut Tern, ev| {
		if matches!(WebEvent::of(ev), Some(WebEvent::Focus(true))) {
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
	app.stage.push_pane(PaneView {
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
		wait,
		rec,
		inner: r.body,
		body,
		surfaces: super::surface::Views::default(),
		crash: None,
		bells: 0,
		ripple: None,
		turns: app.session.pane(id).map_or_default(|p| p.signals.turns),
		finish: None,
		head: None,
		shown: None,
		waited: None,
		prog: None,
		profile: None,
		tmux: super::tmux::Layer::default(),
		warm: false,
	});
}

/// Lays the theme each pane's omp profile shows over its body.
///
/// The theme ([`crate::session::Session::pane_theme`]) goes on as the
/// `--omp-<token>` properties its omp surfaces read; tokens that theme
/// leaves out are made invalid there, so they fall back to the surfaces'
/// own colors rather than the window theme's. A pane without a profile
/// keeps the window's.
pub fn sync_profiles(app: &mut Tern) {
	let dark = app.theme == stencil_kit::Theme::Dark;
	let Tern { ui, session, stage, .. } = app;
	for view in &mut stage.panes {
		let variant = session.pane_theme(view.id, dark);
		if view.profile == variant {
			continue;
		}
		let mut style = ui.style(view.inner);
		match variant {
			Some(variant) => {
				for (name, value) in variant.omp_tokens() {
					style.var(&name, value.as_deref().unwrap_or("initial"));
				}
			},
			None => {
				for (name, _) in view.profile.iter().flat_map(|v| v.omp_tokens()) {
					style.clear_var(&name);
				}
			},
		}
		view.profile = variant;
	}
}

/// Developer crash injection for CLI requests and scenarios.
///
/// A live screen surface uses its actual view; other bodies get a full-pane
/// view instead of crashing an old inline surface somewhere in scrollback.
/// The pane takes focus and its crashed page the keys.
pub fn crash_pane(app: &mut Tern, pane: u64, why: &str) -> Result<(), String> {
	let _span = tracing::debug_span!("pane_crash", pane).entered();
	if app.session.pane(pane).is_none() {
		return Err(format!("crash-pane: pane {pane} does not exist"));
	}
	app.session.focus(pane);
	app.render();
	let Tern { ui, stage, session, .. } = app;
	let mounted = stage
		.pane_mut(pane)
		.ok_or_else(|| format!("crash-pane: pane {pane} is not mounted"))?;
	if let Some(term) = session.pane(pane).and_then(|p| p.term.as_ref())
		&& term.screen().surfaces().page().is_some()
		&& let Some(view) = mounted.surfaces.live_mut(term)
	{
		view.crash(ui, why);
	} else {
		let cover = mounted.crash.get_or_insert_with(|| {
			let root = ui!(ui, mounted.inner =>
				<div class="tn-crash-cover"/>
			)
			.root;
			let view = stencil_surface::View::mount(ui, stencil_surface::Hosts {
				main:  root,
				dock:  root,
				layer: root,
			});
			Crash { root, view }
		});
		cover.view.crash(ui, why);
	}
	focus_grid(app);
	Ok(())
}

/// Mounts git block `id`'s view into its pane `body`.
fn mount_git(
	ui: &mut stencil_ui::Ui<Tern>,
	body: NodeId,
	id: u64,
	block: crate::session::GitBlock,
) -> BodyView {
	let root = stencil_git::repos::Place::new(crate::session::hosts::host_of(id), block.root);
	BodyView::Git(Box::new(super::git::mount_block(ui, body, id, root)))
}

/// A double click on a pane header: goes to a summoned pane where it lives,
/// keeps the glimpse beside its owner, pins a preview file block, else
/// zooms the pane.
fn head_double_click(app: &mut Tern, id: u64) {
	if app.session.is_summoned(id) {
		super::summon::visit(app);
		return;
	}
	// A PiP's strip: its own double-click (focus, expand) runs on its card.
	if app.session.is_pip(id) {
		return;
	}
	if app.session.is_glimpse(id) {
		super::glimpse::keep(app, super::file::Where::Beside);
		return;
	}
	// A block on a Workplane: the camera frames its sheet.
	if let Some(plane) = app.session.workplane_of(id).filter(|&plane| plane != id) {
		app.session.focus(id);
		app.render();
		super::workplane::frame(app, plane, id);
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
	if app.session.focus_id() != Some(id) && super::phone_peek::peeked(app) != Some(id) {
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
		|| (cfg!(target_os = "macos") && ev.mods.secondary);
	if !secondary || app.ui.closest(ev.target, "input").is_some() {
		return;
	}
	ev.prevent();
	ev.stop();
	menus::pane_menu(app, id, GridMenu { x: ev.x, y: ev.y, ..GridMenu::default() });
}

/// A press on a pane header: focus, or its menu on the secondary button.
fn head_press(app: &mut Tern, id: u64, ev: &mut Event) {
	let summoned = app.session.is_summoned(id);
	if app.session.is_pip(id) && !summoned {
		super::pip::press(app, id, ev, true);
		return;
	}
	if super::panedrag::middle_close(app, id, ev) {
		return;
	}
	let secondary = ev.button == stencil_ui::PointerButton::Secondary
		|| (cfg!(target_os = "macos") && ev.mods.secondary);
	if summoned {
		// A summoned pane stays where it lives: its header only focuses.
		app.session.focus(id);
		app.render();
	} else if app.session.on_plane(id) {
		// A block on a Workplane moves on its plane, not between splits.
		super::workplane::grab(app, id, ev);
	} else {
		super::panedrag::arm(app, super::panedrag::Dragged::Pane(id), ev);
		app.session.focus(id);
		app.render();
	}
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

/// A press selected the session's tab: the stage lags the switch ([`Lag`]);
/// call before the render showing it. Not when nothing showed yet, the tab
/// shown is gone or still the session's, the tab peek zooms into the new
/// tab itself, or either tab floats `PiP`s (they follow the session's tab).
/// A lag already under way stands: the stage then shows whichever tab is
/// current when it ends.
///
/// Only presses lag: the keyboard focus goes to the new tab's pane at once,
/// and a hidden text field takes no typed text, so keys typed right after
/// a shortcut switched tabs would be lost.
pub(super) fn lag(app: &mut Tern) {
	if app.stage.lag.is_some() || super::peek::is_open(app) {
		return;
	}
	let (Some(was), Some(now)) = (app.stage.laid.as_ref().map(|l| l.tab), app.session.tab()) else {
		return;
	};
	let floats = |t: &Tab| !t.pips.is_empty();
	if now.id == was || floats(now) || app.session.tab_by_id(was).is_none_or(floats) {
		return;
	}
	let due = app.ui.now + LAG_MS;
	app.stage.lag = Some(Lag { tab: was, due });
	app.ui.wake_at(due);
}

/// Whether a swipe's tab switch slides on the carousel ([`Slide`]): Tiles,
/// Slide between tabs on (Settings › Appearance). The tab swipe hands its
/// release over to it ([`carry`]); clicks and keys never slide.
pub(super) fn slides(app: &Tern) -> bool {
	app.session.settings.tab_slide
		&& super::shell::layout(app) == Some(crate::settings::Layout::Tiles)
}

/// The next tab switch steps `step` through the tabs (⇧⌘] / ⇧⌘[, the tab
/// swipe): its slide runs that way, past either end too, whatever the
/// tabs' order says.
pub(super) const fn head(app: &mut Tern, step: isize) {
	app.stage.heading.step = Some(step);
}

/// The next tab switch is a swipe's: it slides on the carousel, the tab
/// leaving starting `x` px off its place (where the fingers left the
/// stage).
pub(super) const fn carry(app: &mut Tern, x: f32) {
	app.stage.heading.from = Some(x);
}

/// Which way the switch from `old` to `new` slides on the carousel: 1 when
/// the new tab comes in from the right (the next one, or the step's way),
/// -1 from the left; `None` when it shows at once. Only a swipe's switch
/// slides (`heading.from`, [`carry`]); none does in other layouts, with
/// the overview up or a divider held, when the tab leaving closed, and
/// when either tab floats a picture in picture, a glimpse or holds a
/// browser page (a native view that a transform does not move), in a split
/// or hanging off a sheet.
fn slide_way(app: &Tern, old: &Laid, new: &Laid, heading: Heading) -> Option<f32> {
	let step = heading.step;
	if heading.from.is_none()
		|| !slides(app)
		|| app.stage.drag.is_some()
		|| super::peek::is_open(app)
		|| super::peek::zooming(app)
	{
		return None;
	}
	let plain = |laid: &Laid| {
		!laid.panes.is_empty()
			&& laid
				.panes
				.iter()
				.all(|&(id, _)| app.stage.web(id).is_none())
			&& app.session.tab_by_id(laid.tab).is_some_and(|t| {
				t.pips.is_empty()
					&& t.glimpse.is_none()
					&& t.plane_panes().all(|id| app.stage.web(id).is_none())
			})
	};
	if !plain(old) || !plain(new) {
		return None;
	}
	let at = |tab: u64| app.session.tabs.iter().position(|t| t.id == tab);
	let ahead = step.map_or_else(|| at(new.tab) > at(old.tab), |step| step > 0);
	Some(if ahead { 1.0 } else { -1.0 })
}

/// Whether the stage lags a tab switch ([`Lag`]).
pub(super) const fn lagging(app: &Tern) -> bool {
	app.stage.lag.is_some()
}

/// Ends a lagging switch ([`Lag`]): the session's tab shows now, the tab
/// strip's motion held over the frame paying for it
/// ([`super::tabbar::hold_motion`]).
fn catch_up(app: &mut Tern) {
	let Some(lag) = app.stage.lag.take() else {
		return;
	};
	if app.session.tab().is_some_and(|t| t.id != lag.tab) {
		super::tabbar::hold_motion(app);
	}
	app.render();
}

/// The tab the stage shows: the session's, unless a switch still lags
/// ([`Lag`]).
fn shown(app: &Tern) -> Option<&Tab> {
	app.stage
		.lag
		.as_ref()
		.and_then(|lag| app.session.tab_by_id(lag.tab))
		.or_else(|| app.session.tab())
}

/// The panes the stage draws: the shown tab's ([`Tab::visible`]) and the
/// front summoned pane over them ([`super::summon`]).
fn drawn(app: &Tern) -> Vec<u64> {
	let mut panes = shown(app).map_or_default(Tab::visible);
	panes.extend(app.session.summoned().first());
	panes
}

/// The pane with the keys on the stage: the front summoned pane, else the
/// shown tab's focused one.
fn keyed(app: &Tern) -> Option<u64> {
	let front = app.session.summoned().first().copied();
	front.or_else(|| shown(app).map(|t| t.focus))
}

/// Where tab `tab` lays out its tree panes (fractions of the stage) and its
/// dividers: its split, or its focused leaf alone while zoomed or on the
/// phone (`one`), which shows a split tab a pane at a time.
fn arrangement(tab: &Tab, one: bool) -> (Vec<(u64, Rect)>, Vec<Divider>) {
	if tab.zoomed || one {
		(vec![(tab.focused_leaf(), crate::layout::FULL)], Vec::new())
	} else {
		tab.root.layout(crate::layout::FULL)
	}
}

/// Whether the window rests enough to warm a pane up ([`Warming`]), whose
/// frame may run long: no input for a while
/// ([`stencil_ui::anim::FramePolicy::interacting`]), no press held, and
/// nothing moving that the long frame would stall (the stage's lagging
/// switch, rearrangement or divider drag, the tab strip, the overview).
pub(super) fn resting(app: &Tern) -> bool {
	!app.ui.frame_policy().interacting
		&& app.ui.input().pressed().is_none()
		&& app.stage.lag.is_none()
		&& app.stage.motion.is_none()
		&& app.stage.drag.is_none()
		&& !super::tabbar::moving(app)
		&& !super::peek::is_open(app)
}

/// The next pane to warm up ([`Warming`]), in the order the window wants
/// screens ([`Session::sync_order`]: the current session's tabs nearest
/// the shown one first, then the other sessions'): one drawing a grid whose
/// screen came, which its tab lays out but which has not laid out since it
/// mounted, in a tab the stage does not show.
fn cold(app: &Tern) -> Option<u64> {
	let shown = shown(app).map(|t| t.id);
	let one = super::phone::on(app);
	let (order, _) = app.session.sync_order();
	order.into_iter().find(|&id| {
		let view = app.stage.pane(id);
		let tab = app.session.tab_of(id).map(|at| &app.session.tabs[at]);
		view.is_some_and(|v| !v.warm && v.body.grid().is_some())
			&& app
				.session
				.pane(id)
				.is_some_and(|p| p.term.is_some() || p.ended.is_some())
			&& tab.is_some_and(|t| {
				Some(t.id) != shown && arrangement(t, one).0.iter().any(|(p, _)| *p == id)
			})
	})
}

/// Starts warming the next pane up ([`Warming`]) once one is due and the
/// window rests, laying it out for this frame ([`sync`]); true when it did.
/// While the user gives input, it looks again once the input may have
/// stopped.
fn warm(app: &mut Tern) -> bool {
	let now = app.ui.now;
	if app.stage.warming.is_some()
		|| now < app.stage.warm_at
		|| app
			.stage
			.panes
			.iter()
			.all(|v| v.warm || v.body.grid().is_none())
	{
		return false;
	}
	app.stage.warm_at = now + WARM_GAP_MS;
	let Some(cell) = measured(app) else {
		return false;
	};
	let Some(pane) = cold(app) else {
		return false;
	};
	if !resting(app) {
		// Input stops without a frame; the rest (a press, motion, the
		// overview) ends with one, which looks again.
		if app.ui.frame_policy().interacting {
			app.ui.wake_at(now + stencil_window::INPUT_HOLD_MS);
		}
		return false;
	}
	tracing::debug!(pane, "pane warming up");
	if let Some(grid) = app.stage.grid_mut(pane) {
		grid.adopt_cell(&mut app.ui, cell);
	}
	app.stage.warming = Some(Warming { pane, tries: 0 });
	sync(app);
	true
}

/// Where the pane warming up ([`Warming`]) lays out out of sight, and the
/// look of its tab: its place there (`one`: on the phone, which lays a tab
/// out a pane at a time). A pane gone, whose tab shows, or which its tab no
/// longer lays out (zoomed away, popped out) ends its warm-up, as does the
/// overview opening (its darkroom lays hidden panes out itself).
fn warm_place(app: &mut Tern, one: bool) -> Option<(u64, Rect, Look)> {
	let pane = app.stage.warming?.pane;
	let shown = shown(app).map(|t| t.id);
	let placed = app
		.session
		.tab_of(pane)
		.map(|at| &app.session.tabs[at])
		.filter(|t| Some(t.id) != shown && !super::peek::is_open(app))
		.and_then(|t| {
			let (rects, _) = arrangement(t, one);
			let rect = rects.into_iter().find(|(id, _)| *id == pane)?.1;
			Some((rect, Look::of(app, Some(t))))
		});
	if let Some((rect, look)) = placed {
		Some((pane, rect, look))
	} else {
		end_warm(app);
		None
	}
}

/// Fits the pane warming up ([`Warming`]) where the frame laid it out, out
/// of sight, without resizing its program or telling it anything
/// ([`super::surface::refresh_hidden`], `cx` as for the panes shown). Its
/// views settled there, or out of tries, the warm-up ends; else the next
/// frame fits it again.
fn fit_warm(app: &mut Tern, cx: &super::surface::Cx) {
	let Some(mut w) = app.stage.warming else {
		return;
	};
	let tab = app
		.session
		.tab_of(w.pane)
		.map(|at| app.session.tabs[at].clone());
	let look = Look::of(app, tab.as_ref());
	let place = app
		.session
		.pane(w.pane)
		.and_then(|p| composer_place(look.places, || app.session.place(p)));
	let run_code = super::runs::here(&app.session, w.pane);
	let tags = app.session.chat_tags(w.pane);
	let checkout = app.session.shows_checkout(w.pane);
	let Tern { ui, session, stage, .. } = app;
	let settled = match (stage.surfaces_mut(w.pane), session.pane_mut(w.pane)) {
		(Some((grid, views)), Some(pane)) => {
			let caption = pane.label();
			let me = super::surface::PaneCx {
				id: w.pane,
				dir: pane.dir.path.clone(),
				focused: look.typed == Some(w.pane),
				caption: &caption,
				place: place.as_ref(),
				run_code,
				attach: super::surface::attaches(pane),
				profile: &tags.profile,
				pull: tags.pull.as_ref(),
				git: tags.git.as_ref(),
				checkout,
			};
			pane
				.term
				.as_mut()
				.or(pane.ended.as_mut())
				.is_none_or(|term| super::surface::refresh_hidden(ui, grid, views, term, &me, cx))
		},
		_ => true,
	};
	w.tries += 1;
	app.stage.warming = Some(w);
	if settled || w.tries >= WARM_TRIES {
		end_warm(app);
	} else {
		let now = app.ui.now;
		app.ui.wake_at(now);
	}
}

/// Ends the warm-up under way ([`Warming`]): its pane goes back out of
/// sight, warm once it fitted there (else a later warm-up tries again), and
/// the next waits [`WARM_GAP_MS`].
fn end_warm(app: &mut Tern) {
	let Some(w) = app.stage.warming.take() else {
		return;
	};
	tracing::debug!(pane = w.pane, tries = w.tries, "pane warmed up");
	let due = app.ui.now + WARM_GAP_MS;
	app.stage.warm_at = due;
	app.ui.wake_at(due);
	let Some(view) = app.stage.pane_mut(w.pane) else {
		return;
	};
	view.warm |= w.tries > 0;
	let root = view.root;
	app.ui.remove_class(root, "still");
	retime_still(&mut app.ui, root);
}

/// The pane its program's composer shows as typed in: `focus`, unless a
/// press is just focusing it, or the keyboard of a touch client is down
/// ([`super::softkeys::may_focus`]) or comes up with the finger's press
/// under way ([`super::softkeys::engaging`]). A press keeps the composer
/// folded until it ends: unfolding grows the composer and moves the
/// transcript under the pointer, so the release would land beside what was
/// pressed (a block's Copy) and the click would miss it, and a hold would
/// open its menu over a composer on the move.
fn typed_in(app: &Tern, focus: Option<u64>) -> Option<u64> {
	let pressed = app
		.stage
		.pressed
		.filter(|_| app.ui.input().pressed().is_some());
	focus.filter(|&id| {
		pressed != Some(id) && super::softkeys::may_focus(app) && !super::softkeys::engaging(app)
	})
}

/// Syncs panes, layout, dividers, headers, cards and grids with the
/// session, and gives the focused pane keyboard focus.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("stage_sync").entered();
	let ripples = app.session.settings.ripples;
	let heading = std::mem::take(&mut app.stage.heading);
	sync_face(app);
	app.session.fit(floor(app));
	// The headers' git parts: read the directories now on screen.
	app.session.watch_git();
	let alive: Vec<u64> = app.session.panes.iter().map(|p| p.id).collect();
	let tab = shown(app).cloned();
	// The phone shell shows a split tab a pane at a time: the focused one,
	// as a zoom would (its drawer lists the others). The session hears it:
	// what it announces depends on which panes are in sight.
	let one = super::phone::on(app);
	app.session.solo = one;
	let (rects, dividers) = tab.as_ref().map_or_default(|t| arrangement(t, one));
	// PiPs: which tree panes popped out, which PiPs docked (their entrance
	// is the PiP view's, from where they floated).
	let before: Vec<(u64, Rect)> = app.stage.laid.as_ref().map_or_default(|l| l.panes.clone());
	super::pip::note_popped(app, &before);
	let docked = super::pip::docked(app);
	let laid = tab.as_ref().map(|t| Laid {
		tab:      t.id,
		zoomed:   t.zoomed || one,
		panes:    rects.clone(),
		dividers: dividers
			.iter()
			.map(|d| (d.split, d.axis, d.at(t.root.ratio(d.split).unwrap_or(0.5))))
			.collect(),
	});
	// A new arrangement animates when it rearranges the same tab: a
	// rearrangement under way retargets (every pane glides on from where it
	// shows); anything else lands the one under way at once.
	let mut paths: Paths = Vec::new();
	let mut exits: Paths = Vec::new();
	let mut flying = None;
	let mut rearranged = false;
	let mut slid = false;
	let mut kind_ms = MOVE_MS;
	if laid != app.stage.laid {
		// A slide under way hands the next its tab where it stands (and
		// the Files pane it took away, still away: [`start_slide`]).
		let carried = app
			.stage
			.motion
			.as_ref()
			.and_then(|m| m.slide)
			.map(|s| s.at(app.ui.now));
		let same_tab = app.stage.drag.is_none()
			&& matches!((&app.stage.laid, &laid), (Some(old), Some(new)) if old.tab == new.tab);
		let retained = if same_tab && app.stage.motion.as_ref().is_some_and(|m| m.slide.is_none()) {
			let mut motion = app.stage.motion.take();
			if let Some(timer) = motion.as_mut().and_then(|m| m.timer.take()) {
				app.ui.cancel_timer(timer);
			}
			motion
		} else {
			end_motion(app);
			None
		};
		let before = app.stage.laid.take();
		// A tab leaving the stage keeps the frame it last showed as its
		// thumbnail: its panes paint once more, out of sight (`.still`).
		if let Some(old) = &before
			&& laid.as_ref().is_none_or(|new| new.tab != old.tab)
		{
			super::thumbs::take(app, old.tab, &old.panes);
		}
		if let (Some(old), Some(new)) = (&before, &laid)
			&& same_tab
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
			(paths, exits) = plan(&old.panes, &new.panes, &alive, zoom);
			kind_ms = if old.zoomed != new.zoomed {
				ZOOM_MS
			} else if old.panes.len() != new.panes.len() {
				SPLIT_MS
			} else {
				MOVE_MS
			};
			// Panes still gliding from the motion under way glide on to
			// their places from where they show ([`present`]); a pane closed
			// on the way slides out of the box it is laid out in.
			if let Some(motion) = &retained {
				for &(id, to) in &new.panes {
					if motion.moving.contains(&id) && !paths.iter().any(|(p, _)| *p == id) {
						paths.push((id, Path::kept(to, to)));
					}
				}
				for (id, p) in &mut exits {
					if let Some(&(_, at)) = motion.held.iter().find(|(h, _)| h == id) {
						p.layout = at;
					}
				}
			}
			paths.retain(|(id, _)| !docked.contains(id));
			// A moved, swapped or dropped pane (the focused one) travels
			// over its neighbors.
			if old.zoomed == new.zoomed && old.panes.len() == new.panes.len() {
				flying = tab
					.as_ref()
					.map(|t| t.focus)
					.filter(|f| paths.iter().any(|(id, _)| id == f));
			}
		} else if let (Some(old), Some(new)) = (&before, &laid)
			&& old.tab != new.tab
			&& let Some(sign) = slide_way(app, old, new, heading)
		{
			let w = app.ui.box_size(app.stage.root).w;
			if w > 0.0 {
				let (from, v) = heading
					.from
					.map(|x| (x, 0.0))
					.or(carried)
					.unwrap_or((0.0, 0.0));
				let to = -sign * (w + super::files::room(app));
				let slide = Slide { start: app.ui.now, from, to, v };
				let cards = app
					.session
					.tab_by_id(old.tab)
					.map_or_default(|t| t.plane_panes().collect());
				app.stage.motion = Some(Motion {
					held: old.panes.clone(),
					slide: Some(slide),
					cards,
					..Motion::default()
				});
				slid = true;
			}
		}
		app.stage.laid.clone_from(&laid);
		let size = app.ui.box_size(app.stage.root);
		present(app, retained.as_ref(), &mut paths, size);
		present(app, retained.as_ref(), &mut exits, size);
		rearranged = !paths.is_empty() || !exits.is_empty() || retained.is_some();
		if rearranged {
			let mut motion = retained.unwrap_or_default();
			motion.held = paths
				.iter()
				.filter(|(_, p)| p.layout != p.to)
				.map(|&(id, p)| (id, p.layout))
				.collect();
			app.stage.motion = Some(motion);
		}
	}
	let mut alive_set: HashSet<u64> = alive.iter().copied().collect();
	// Retire a provisional file view once its host binds a more specific block.
	// Its id stays in `alive` so the new body mounts in the same pane below.
	for view in &app.stage.panes {
		if view.body.file().is_some()
			&& app
				.session
				.pane(view.id)
				.is_some_and(|p| p.file().is_none())
		{
			alive_set.remove(&view.id);
		}
	}
	// Reviews that end put back their repository's open file.
	let ended: Vec<super::git::review::Ending> = app
		.stage
		.panes
		.iter()
		.filter(|v| !alive_set.contains(&v.id))
		.filter_map(|v| v.body.git())
		.filter_map(super::git::review::ending)
		.collect();
	let ui = &mut app.ui;
	let mut ghosts = Vec::new();
	app.stage.retain_panes(|v| {
		let keep = alive_set.contains(&v.id);
		if !keep {
			// A closed pane's last frame stays to slide out.
			tracing::debug!(id = v.id, "pane view closed");
			if let Some(screen) = v.body.screen() {
				screen.release(ui);
			}
			if let Some(plane) = v.body.workplane() {
				plane.release(ui);
			}
			// A page sliding out is still there to keep a still of.
			if let Some(web) = v.body.web() {
				web.keep_still(ui);
			}
			if exits.iter().any(|(id, _)| *id == v.id) {
				ghosts.push((v.id, v.root));
			} else {
				ui.remove(v.root);
			}
		}
		keep
	});
	for review in ended {
		super::git::review::end(app, review);
	}
	// A closed pane's surface views went without unmounting their slots.
	super::surface_media::keep_panes(app, &alive);
	for id in alive {
		if app.stage.pane_root(id).is_none() {
			mount_isolated(app, id);
		}
	}
	sync_profiles(app);
	let empty = tab.is_none();
	app.ui.toggle_class(app.stage.root, "empty", empty);
	// `multi` and `lone` go on the panes shown (and the closed ones sliding
	// out), not the stage: a class on the stage would restyle every hidden
	// tab's panes whenever a split comes or goes.
	let mut look = Look::of(app, tab.as_ref());
	// The front summoned pane has the keys over the tab ([`super::summon`]).
	let front = app.session.summoned().first().copied();
	if front.is_some() {
		look.focus = front;
		look.typed = typed_in(app, front);
	}
	let warm = warm_place(app, one);
	let glimpse = tab.as_ref().and_then(|t| t.glimpse).map(|g| g.pane);
	let peeked = super::phone_peek::peeked(app);
	super::pip::plan(app);
	// What lies on the shown tab's Workplane shows where its camera says.
	let plane = super::workplane::plan(app, tab.as_ref());
	let on_workplane = tab.as_ref().is_some_and(
		|t| matches!(t.root, Node::Leaf(id) if app.session.pane(id).is_some_and(Pane::is_workplane)),
	);
	app.ui.toggle_class(app.stage.root, "wp", on_workplane);
	for &(_, root) in &ghosts {
		app.ui.toggle_class(root, "multi", look.multi);
		app.ui.toggle_class(root, "lone", look.lone);
	}
	let focus = tab.as_ref().map(|t| (t.id, look.focus.unwrap_or(t.focus)));
	let refocused = app.stage.focus != focus;
	hand_off_focus(app, focus, &rects);
	sync_dividers(app, &dividers, tab.as_ref().map(|t| &t.root));
	let held = app.stage.motion.as_ref().map_or_default(|m| m.held.clone());
	let sliding = app.stage.motion.as_ref().is_some_and(|m| m.slide.is_some());
	let held_cards = app
		.stage
		.motion
		.as_ref()
		.map_or_default(|m| m.cards.clone());
	let font = app.session.settings.font_size;
	let settings = &app.session.settings;
	let grid_options = Options {
		padding: Vec2::from(settings.padding()),
		cell_width: settings.adjust_cell_width,
		cell_height: settings.adjust_cell_height,
		smooth_scroll: settings.smooth_scroll,
		option_as_alt: settings.option_as_alt.alt(),
		keyboard: settings.keyboard(),
		ime: settings.terminal_ime,
		cursor: settings.cursor.style(settings.cursor.terminals),
		composer: settings.cursor.style(settings.cursor.composer),
		autocorrect: settings.chat_autocorrect,
		pointer: settings.pointer_shape.pointer(),
		scrollbar: settings.scrollbar.scrollbar(),
		..profile::GRID
	};
	let studio = super::shell::layout(app) == Some(crate::settings::Layout::Studio);
	let tmux_status = app.session.settings.tmux_status;
	let dim = app.session.settings.unfocused_dim;
	let shown = super::surface::Cx::of(app, true);
	let mut unfloated = Vec::new();
	// Panes that have waited on you long enough to wear the attention ring
	// while they show unfocused (the needs-you ladder, `inbox::RING_MS`).
	let now = app.ui.now;
	let ringing: Vec<u64> = app
		.stage
		.panes
		.iter()
		.map(|v| v.id)
		.filter(|&id| {
			app.needs
				.model
				.waiting_since(id)
				.is_some_and(|since| now - since >= super::inbox::RING_MS)
		})
		.collect();
	let Tern { ui, session, stage, pip, recorder, .. } = app;
	// The rows' room off the stage's foot, for what clears the home
	// indicator, and the unfocused panes' wash (stage.css).
	ui.style(stage.root)
		.var("--tn-pad-y", Length::Px(grid_options.padding.y))
		.var("--tn-dim", f32::from(dim) / 100.0);
	let window_focused = session.window_focused;
	for view in &mut stage.panes {
		// A pane on its way out of sight (zooming in) shows until the
		// motion ends.
		let me = view.id;
		let summoned = front == Some(me);
		let session_pip = session.is_pip(me);
		let floating = !summoned && (session_pip || pip.shows(me));
		let glimpsed = glimpse == Some(me);
		// Over the tab, undimmed and alone: the glimpse or the front
		// summoned pane.
		let standing = glimpsed || summoned;
		// A sheet or tile of the shown Workplane: its box is the plane's to
		// write ([`super::workplane::sync`]).
		let lying = plane.of(me).filter(|_| !glimpsed).copied();
		let placed =
			move |list: &[(u64, Rect)]| list.iter().find(|(id, _)| *id == me).map(|(_, r)| *r);
		// Where a pane in flight lands; `None` for one not in flight.
		let mut lands = None;
		let rect = if summoned {
			Some(super::summon::RECT)
		} else if glimpsed {
			Some(super::glimpse::RECT)
		} else if lying.is_some() || held_cards.contains(&me) {
			// A card of the shown plane, or of the one sliding out, which
			// keeps the box its Workplane last wrote.
			Some(crate::layout::FULL)
		} else if floating {
			pip.shows(me).then_some(crate::layout::FULL)
		} else if peeked == Some(me) {
			Some(crate::layout::FULL)
		} else {
			// A pane in flight stays laid out where its motion holds it.
			lands = placed(&held).and_then(|_| placed(&rects));
			placed(&held).or_else(|| placed(&rects))
		};
		// The pane warming up lays out at its place in its own tab, out of
		// sight, wearing that tab's look.
		let warming = warm.as_ref().filter(|(id, ..)| rect.is_none() && *id == me);
		let (rect, worn) = match warming {
			Some((_, r, warm_look)) => (Some(*r), warm_look),
			None => (rect, &look),
		};
		ui.toggle_class(view.root, "off", rect.is_none() || warming.is_some());
		// Park owns the pause on the body, not the root: phone watch and tab
		// thumbnails may independently pause the root during a recording.
		// Only the capture box toggles as a parked face is refreshed.
		let parked = rect.is_none() && session.parked(me);
		if ui.has_class(view.root, "pk-parked") != parked {
			ui.toggle_class(view.root, "pk-parked", parked);
			ui.toggle_class(view.inner, "sf-paused", parked);
		}
		if warming.is_some() {
			ui.add_class(view.root, "still");
		} else {
			view.warm |= rect.is_some();
		}
		retime_still(ui, view.root);
		// The page follows the session out of sight too: a page pointed
		// elsewhere in a tab not shown, or a PiP not placed, still loads.
		if let (Some(web_view), Some(tabs)) =
			(view.body.web_mut(), session.pane(me).and_then(Pane::tabs))
		{
			web_view.show(ui, tabs);
			// The phone's address capsule names the shown page's site.
			super::browser::label(ui, web_view, tabs.shown());
			// Its store's name follows switches and session renames.
			let store = super::webdata::chip_label(session, me);
			web_view.show_profile(ui, store.as_deref());
			// Its pages load from its host, named in its toolbar.
			let route = super::browser::route(session, me);
			web_view.show_route(ui, route.as_ref().map(|(via, proxy)| (via.as_str(), proxy)));
			// Its host's files and `localhost` load from there.
			#[cfg(native)]
			{
				use stencil_webview::WebDocument as _;
				let route = super::file::served::addresses(session, me);
				for (_, page) in web_view.pages() {
					ui.set_web_addresses(page, route.as_ref());
				}
			}
		}
		let Some(r) = rect else {
			if let Some(pane) = session.pane_mut(view.id) {
				// A turn that ends out of sight marks the tab, not the
				// pane's edge once its tab shows.
				view.turns = pane.signals.turns;
				if let Some(term) = pane.term.as_mut() {
					super::surface::hide(&mut view.surfaces, term);
				}
				super::tmux::hide(&mut view.tmux, pane);
			}
			continue;
		};
		// The tab sliding out keeps the look it last showed.
		if sliding && placed(&rects).is_none() && lying.is_none() {
			continue;
		}
		let on = worn.focus == Some(view.id);
		ui.toggle_class(view.root, "on", on);
		ui.toggle_class(view.root, "glimpse", glimpsed);
		ui.toggle_class(view.root, "summoned", summoned);
		ui.toggle_class(view.root, "sheet", lying.is_some_and(|p| !p.tile));
		ui.toggle_class(view.root, "tile", lying.is_some_and(|p| p.tile));
		if lying.is_some() {
			// A card on the plane: its own look, no split's, and no longer
			// the picture in picture it may have been.
			if ui.has_class(view.root, "pip") {
				unfloated.push((view.root, view.id));
			}
			ui.toggle_class(view.root, "dim", dim > 0 && !on);
			ui.toggle_class(view.root, "multi", false);
			ui.toggle_class(view.root, "lone", false);
			edges(ui, view.root, None);
		} else if floating {
			// Its box, classes and motion are the PiP view's.
			ui.toggle_class(view.root, "dim", false);
			ui.toggle_class(view.root, "multi", false);
			ui.toggle_class(view.root, "lone", false);
			edges(ui, view.root, None);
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
			let veiled = worn.multi || worn.pip_focused;
			ui.toggle_class(view.root, "dim", dim > 0 && veiled && !on && !standing);
			ui.toggle_class(view.root, "multi", worn.multi && !standing);
			ui.toggle_class(view.root, "lone", worn.lone && !standing);
			// Where it lands counts, not the box a motion holds it in (as
			// tall as it was and will be).
			edges(ui, view.root, Some(lands.unwrap_or(r)));
		}
		let git = session.git_of(view.id).cloned();
		let place = session.pane(view.id).map_or_default(|p| session.place(p));
		let run_code = super::runs::here(session, view.id);
		let tags = session.chat_tags(view.id);
		let checkout = session.shows_checkout(view.id);
		let wait = wait_of(session, view.id);
		let Some(pane) = session.pane_mut(view.id) else {
			continue;
		};
		// A card on a plane always wears its header, its handle; the
		// Workplane under them wears none, its tab names it.
		let headed = lying.is_some() || (!floating && worn.headed && !pane.is_workplane());
		ui.toggle_class(view.root, "headed", standing || headed);
		// An exited program's transcript draws once more, its surfaces
		// closed. The grid fits its element once the frame is laid out
		// ([`fit`]).
		if let Some(grid) = view.body.grid_mut() {
			grid.set_options(ui, grid_options);
			// The phone's touch controls over the cells (term_blocks.rs).
			grid.set_touch(ui, one);
			grid.set_font(ui, font);
			let caption = pane.label();
			let me = super::surface::PaneCx {
				id: view.id,
				dir: pane.dir.path.clone(),
				focused: worn.typed == Some(view.id),
				caption: &caption,
				place: composer_place(worn.places, || &place),
				run_code,
				attach: super::surface::attaches(pane),
				profile: &tags.profile,
				pull: tags.pull.as_ref(),
				git: tags.git.as_ref(),
				checkout,
			};
			if let Some(term) = pane.term.as_mut().or(pane.ended.as_mut()) {
				super::surface::sync(ui, grid, &mut view.surfaces, term, &me, &shown);
			}
			super::tmux::sync(
				ui,
				&mut view.tmux,
				view.inner,
				pane,
				grid_options,
				font,
				worn.typed == Some(view.id),
				tmux_status,
				&shown,
			);
		}
		let float = session_pip.then_some(pip.expanded_is(me));
		let zoomed = worn.zoomed && on && !session_pip;
		let lone = worn.lone && lying.is_none();
		sync_head(ui, view, pane, &place, git, zoomed, lone, studio, float);
		sync_card(ui, view, pane, &place, one);
		sync_wait(ui, view, wait);
		// A program drawing a live surface shows its own progress (omp's
		// composer takes the live tint): the bar steps aside.
		let own = pane
			.term
			.as_ref()
			.is_some_and(|t| view.surfaces.live(t).is_some());
		sync_progress(ui, view, pane.progress().filter(|_| !own));
		// An agent's turn that ended where the user wasn't looking (not the
		// focused pane of the focused window) closes its edge ring; in sight,
		// the glow just fades. A new turn under the glow ends the ring. Out
		// of sight (warming up), it marks the tab, as for any hidden pane.
		if pane.signals.turns != view.turns {
			view.turns = pane.signals.turns;
			if !(on && window_focused) && warming.is_none() {
				finish(ui, view);
			}
		} else if pane.carly_working() {
			end_finish(ui, view);
		}
		ui.toggle_class(view.root, "working", pane.carly_working());
		ui.toggle_class(view.root, "zoomed", zoomed);
		let ringed = ringing.contains(&me) && !(on && window_focused);
		ui.toggle_class(view.root, "attn-waiting", ringed);
		// A bell rung out of sight ripples once the pane shows.
		if pane.signals.bells > view.bells && warming.is_none() {
			view.bells = pane.signals.bells;
			let cursor = pane
				.term
				.as_ref()
				.and_then(|t| t.screen().cursor())
				.and_then(|(row, col)| view.body.grid()?.cell_rect(ui, row, col, 1))
				.map(|c| c.center());
			ripple(ui, view, Ripple::Bell, cursor, ripples);
		}
		// A recording's red edge (over the agent's glow) and its control.
		super::record::sync_pane(ui, view.root, &mut view.rec, me, session, recorder);
	}
	super::file::sync(app);
	super::quicklook::sync(app);
	super::procs::sync(app);
	super::screen::sync(app);
	super::sqlite::sync(app);
	super::notebook::sync(app);
	super::board::sync(app);
	super::canvas::sync(app);
	super::workplane::sync(app);
	super::profiler::sync(app);
	super::disasm::sync(app);
	super::explorer::sync_all(app);
	super::carly::block::sync(app);
	super::termlinks::sync(app);
	for (root, id) in unfloated {
		super::pip::unfloat(app, root, id);
	}
	let ms = if rearranged || !ghosts.is_empty() {
		start_motion(app, &paths, &exits, &ghosts, pane_glide(kind_ms), flying);
		kind_ms
	} else {
		0.0
	};
	if slid {
		start_slide(app);
	} else if app.stage.motion.as_ref().is_none_or(|m| m.slide.is_none()) {
		// No carousel under way: a Files pane a slide took away comes back.
		super::files::land(app);
	}
	super::pip::sync(app, (!paths.is_empty()).then_some(ms));
	super::glimpse::sync(app);
	super::summon::show(app);
	super::draft::sync(app);
	// A chrome control the keyboard moved to keeps the keys until another tab
	// or pane takes the focus: a shell reporting a job done must not take them.
	if refocused || !super::tabbar::keyed_on_chrome(app) {
		focus_grid(app);
	}
	// The find bar closes with its pane, now that the panes and `PiPs` are
	// placed: the tab bar, synced after the stage, reads whether it is open
	// (its Find tool's pressed look) and must never read a bar on its way out.
	find::sync(app);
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
	if tab != tab_was || from == to {
		return;
	}
	let at = |id: u64| rects.iter().find(|(p, _)| *p == id).map(|&(_, r)| r);
	let (Some(a), Some(b)) = (at(from), at(to)) else {
		return;
	};
	let (Some(old), Some(new)) = (app.stage.pane_root(from), app.stage.pane_root(to)) else {
		return;
	};
	let d = b.center() - a.center();
	let go = if d.x.abs() <= d.y.abs() {
		"go-c"
	} else if d.x > 0.0 {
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
/// come back the same way.
///
/// A pane that stays keeps its content to its moving top-left corner
/// (terminal text is anchored there), laid out to cover both its places
/// ([`Path::kept`]): its grid never reflows on the way.
fn plan(
	old: &[(u64, Rect)],
	new: &[(u64, Rect)],
	alive: &[u64],
	zoom: Option<(Rect, bool)>,
) -> (Paths, Paths) {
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
	// Zoom: the siblings, where they'd be with the zoomed pane's place
	// stretched over the whole tab, kept flush against it (pinned to the
	// edge that faces it).
	if let Some((f, zooming_in)) = zoom {
		let multi = if zooming_in { old } else { new };
		for &(id, s) in multi.iter().filter(|&&(_, s)| !same(s, f)) {
			let away = Rect::from_origin_size(
				(s.origin() - f.origin()) / Vec2::from(f.size()),
				s.size() / f.size(),
			);
			let facing = |before: bool| if before { Pin::End } else { Pin::Start };
			let pin = (facing(s.x + s.w <= f.x + EDGE_EPS), facing(s.y + s.h <= f.y + EDGE_EPS));
			let (from, to) = if zooming_in { (s, away) } else { (away, s) };
			paths.push((id, Path::reveal(from, to, s, pin)));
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
			Path::kept(from, to)
		} else {
			// A new pane rides in from the edge of the pane it split.
			let source = old
				.iter()
				.map(|&(_, r)| r)
				.filter(|&r| inside(to, r))
				.find_map(|r| edge(to, r));
			let Some((from, pin)) = source else {
				continue;
			};
			Path::reveal(from, to, to, pin)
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
			.map(|&(_, r)| r)
			.filter(|&r| inside(from, r))
			.find_map(|r| edge(from, r));
		if let Some((to, pin)) = exit {
			exits.push((id, Path::reveal(from, to, from, pin)));
		}
	}
	(paths, exits)
}

/// Starts (or retargets) a rearrangement on `spring`: every pane on its
/// [`Path`], the closed panes' `ghosts` sliding out and the dividers
/// traveling with the panes after them, `flying` (the pane moved) over the
/// rest; [`end_motion`] when the last lands. Returns how long that takes
/// (ms).
fn start_motion(
	app: &mut Tern,
	paths: &[(u64, Path)],
	exits: &[(u64, Path)],
	ghosts: &[(u64, NodeId)],
	spring: Glide,
	flying: Option<u64>,
) -> f64 {
	// The stage's own box, as last laid out: a rearrangement doesn't change
	// it, so the key's frame lays the panes out once, in its own pass,
	// rather than here as well (a grow from the Files pane's room measured
	// the stage already, [`grow_from`]).
	let (w, h) = {
		let size = app.ui.box_size(app.stage.root);
		(size.w, size.h)
	};
	if w <= 0.0 || h <= 0.0 {
		end_motion(app);
		return 0.0;
	}
	let px =
		|r: Rect| Rect::from_origin_size(r.origin() * Vec2::new(w, h), r.size() * Size::new(w, h));
	let go = |ui: &mut stencil_ui::Ui<Tern>, root: NodeId, p: &Path| {
		glide(ui, root, px(p.layout), px(p.from), px(p.to), spring.pin(p.pin.0, p.pin.1))
	};
	let mut anims = Vec::new();
	let mut span = 0.0_f64;
	// Only the pane moved crosses others: it rides above them lifted, as
	// does one the motion this retargets still carries. Every other path
	// keeps an edge with its neighbors' (a split, a close, zoom).
	let raised = flying.and_then(|id| app.stage.pane_root(id));
	let was = app
		.stage
		.motion
		.as_mut()
		.map_or_default(|m| std::mem::take(&mut m.lifted));
	let mut lifted = Vec::new();
	let mut glides = Vec::new();
	let mut travels = Vec::new();
	for (id, p) in paths {
		let Some(root) = app.stage.pane_root(*id) else {
			continue;
		};
		// What moved it before goes (sampled already, [`present`]): a
		// travel's box, a glide's transform and crop.
		let before = app
			.stage
			.motion
			.as_mut()
			.map(|m| (m.travels.remove(id), m.glides.remove(id)));
		if let Some((was_travel, was_glide)) = before {
			if let Some(t) = was_travel {
				app.ui.anim_cancel(t.anim);
			}
			// A glide carries on from where it shows itself, unless the
			// pane now travels its box.
			if let Some(anim) = was_glide.filter(|_| p.shrinks()) {
				app.ui.anim_cancel(anim);
			}
		}
		if p.shrinks() {
			let (t, ms) = travel(&mut app.ui, root, p, spring.spring, Size::new(w, h));
			anims.push(t.anim);
			span = span.max(ms);
			travels.push((*id, t));
		} else {
			let (anim, ms) = go(&mut app.ui, root, p);
			anims.push(anim);
			span = span.max(ms);
			glides.push((*id, anim));
		}
		if Some(root) == raised || was.contains(&root) {
			lifted.push(root);
		}
	}
	let mut gone = Vec::new();
	for &(id, root) in ghosts {
		if let Some((_, p)) = exits.iter().find(|(e, _)| *e == id) {
			app.ui.add_class(root, "leaving");
			let (anim, ms) = go(&mut app.ui, root, p);
			anims.push(anim);
			span = span.max(ms);
			gone.push(root);
		}
	}
	// A divider sits on the leading edge of the pane after it: it starts
	// where that pane's rectangle shows. One still traveling from a motion
	// under way glides on from where it shows.
	let laid = app.stage.laid.clone().unwrap_or_default();
	for &(split, axis, at) in &laid.dividers {
		let Some(&(_, node)) = app.stage.dividers.iter().find(|(s, _)| *s == split) else {
			continue;
		};
		let after = paths.iter().find(|(_, p)| match axis {
			Axis::Row => (p.to.x - at).abs() < EDGE_EPS,
			Axis::Column => (p.to.y - at).abs() < EDGE_EPS,
		});
		if after.is_none() && presented(&app.ui, node).is_none() {
			continue;
		}
		// Its place along the stage in stage px (one space for every glide
		// of it), at a unit size: it only travels.
		let place = |along: f32| match axis {
			Axis::Row => Rect::new(along * w, 0.0, 1.0, 1.0),
			Axis::Column => Rect::new(0.0, along * h, 1.0, 1.0),
		};
		let to = place(at);
		let from = after.map_or(to, |(_, p)| {
			place(match axis {
				Axis::Row => p.from.x,
				Axis::Column => p.from.y,
			})
		});
		let (anim, ms) = glide(&mut app.ui, node, to, from, to, spring);
		anims.push(anim);
		span = span.max(ms);
	}
	let timer = app.ui.after(span, |app: &mut Tern| {
		end_motion(app);
		app.render();
	});
	// A retargeted motion's lifted pane that no longer moves comes down.
	for &root in was.iter().filter(|r| !lifted.contains(r)) {
		if app.ui.contains(root) {
			app.ui.remove_class(root, "flying");
		}
	}
	for &root in &lifted {
		app.ui.add_class(root, "flying");
	}
	let motion = app.stage.motion.get_or_insert_default();
	motion.lifted = lifted;
	motion.anims.extend(anims);
	motion.glides.extend(glides);
	motion.travels.extend(travels);
	motion.ghosts.extend(gone);
	motion.moving = paths.iter().map(|&(id, _)| id).collect();
	motion.timer = Some(timer);
	span
}

/// Takes each of `paths`' `from` and speed from where its pane shows now,
/// while `motion` (the one under way) moves it: its box's travel
/// ([`Travel::at`]) or its glide ([`presented`], stage px into fractions).
/// A change during a motion carries on from there, at the speed it had.
/// A pane that stays ([`Path::kept`]) then grows, moves or shrinks from
/// where it shows. `size` is the stage's box the motion under way set off
/// in (its glides' px are fractions of it).
fn present(app: &Tern, motion: Option<&Motion>, paths: &mut Paths, size: Size) {
	if size.w <= 0.0 || size.h <= 0.0 {
		return;
	}
	for (id, p) in paths.iter_mut() {
		let travel = motion.and_then(|m| m.travels.get(id));
		let shown = match travel {
			Some(t) => Some(t.at(app.ui.now)),
			None => app
				.stage
				.pane_root(*id)
				.and_then(|root| presented(&app.ui, root))
				.map(|s| {
					let r = s.rect;
					let (w, h) = (f64::from(size.w), f64::from(size.h));
					let [vx, vy, vw, vh] = s.velocity;
					(Rect::new(r.x / size.w, r.y / size.h, r.w / size.w, r.h / size.h), [
						vx / w,
						vy / h,
						vw / w,
						vh / h,
					])
				}),
		};
		let Some((from, v)) = shown else {
			continue;
		};
		*p = if p.fit {
			Path { v, ..Path::kept(from, p.to) }
		} else {
			Path { from, v, ..*p }
		};
	}
}

/// Has pane `root`'s box itself travel `path` (fractions of a stage of
/// `size` px) on `spring`, from its speed: `left`/`top`/`width`/`height`
/// keyframes, one per 120 Hz frame, until the spring is within half a
/// pixel of rest and all but still (so the last step is under half a
/// pixel), the last exactly `path.to`. Laid out anew every frame, its grid
/// follows its size ([`fit`]). Returns the travel and how long it plays
/// (ms).
fn travel(
	ui: &mut stencil_ui::Ui<Tern>,
	root: NodeId,
	path: &Path,
	spring: SpringParams,
	size: Size,
) -> (Travel, f64) {
	let (from, to) = (path.from, path.to);
	let x0 = [from.x - to.x, from.y - to.y, from.w - to.w, from.h - to.h].map(f64::from);
	let px = [size.w, size.h, size.w, size.h].map(f64::from);
	let end = (0..4)
		.map(|i| spring.settle_time(x0[i] * px[i], path.v[i] * px[i], SAMPLE_HZ))
		.fold(0.0, f64::max);
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "≤ 2 s of frames")]
	let n = (end * SAMPLE_HZ).ceil().max(1.0) as usize;
	let pct = |v: f64| format!("{:.4}%", v * 100.0);
	let frame = |r: [f64; 4]| {
		Frame::new()
			.set(Property::Left, pct(r[0]))
			.set(Property::Top, pct(r[1]))
			.set(Property::Width, pct(r[2]))
			.set(Property::Height, pct(r[3]))
	};
	let target = [to.x, to.y, to.w, to.h].map(f64::from);
	let mut keys = Vec::with_capacity(n + 1);
	for i in 0..n {
		#[expect(clippy::cast_precision_loss, reason = "small frame counts")]
		let t = i as f64 / SAMPLE_HZ;
		let mut r = target;
		for (k, at) in r.iter_mut().enumerate() {
			*at += spring.eval(x0[k], path.v[k], t).0;
		}
		keys.push(frame(r));
	}
	keys.push(frame(target));
	#[expect(clippy::cast_precision_loss, reason = "small frame counts")]
	let ms = n as f64 / SAMPLE_HZ * 1000.0;
	let anim = ui.animate(root, frames(keys), timing(ms, TimingFunction::Linear, Fill::Forwards));
	(Travel { anim, to, x0, v0: path.v, start: ui.now, spring }, ms)
}

/// Starts the tab switch's [`Slide`] that [`sync`] set up: the tab leaving
/// (the held panes and the Files pane, [`super::files::depart`]) and the
/// tab shown travel together, clipped to the stage and the Files pane's
/// room (the tab column stays clear); [`end_motion`] when it ends, and the
/// Files pane lands ([`super::files::land`]).
fn start_slide(app: &mut Tern) {
	let Some(motion) = &app.stage.motion else {
		return;
	};
	let Some(slide) = motion.slide else {
		return;
	};
	let roots = |panes: &[(u64, Rect)]| -> Vec<NodeId> {
		panes
			.iter()
			.filter_map(|&(id, _)| app.stage.pane_root(id))
			.collect()
	};
	let leaving = roots(&motion.held);
	let coming = roots(
		app.stage
			.laid
			.as_ref()
			.map_or_default(|l| l.panes.as_slice()),
	);
	// What lies on either tab's plane slides with it.
	let leaving_cards: Vec<NodeId> = motion
		.cards
		.iter()
		.filter_map(|&id| app.stage.pane_root(id))
		.collect();
	let coming_cards: Vec<NodeId> = app.session.tab().map_or_default(|t| {
		t.plane_panes()
			.filter_map(|id| app.stage.pane_root(id))
			.collect()
	});
	let files = super::files::depart(app);
	// The tab coming in on the panes' spring from where it stands and how
	// fast it moved (a switch during a slide), a keyframe per 120 Hz frame
	// played linearly; the tab leaving keeps a tab ahead of it.
	let spring = slide_spring();
	let (x0, v0) = (f64::from(slide.from - slide.to), slide.v);
	let settle = spring.settle_time(x0, v0, SAMPLE_HZ);
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "≤ 2 s of frames")]
	let samples = (settle * SAMPLE_HZ).ceil().max(1.0) as usize;
	#[expect(clippy::cast_precision_loss, reason = "small frame counts")]
	let curve: Vec<f64> = (0..samples)
		.map(|i| spring.eval(x0, v0, i as f64 / SAMPLE_HZ).0)
		.chain([0.0])
		.collect();
	#[expect(clippy::cast_precision_loss, reason = "small frame counts")]
	let ms = samples as f64 / SAMPLE_HZ * 1000.0;
	let t = timing(ms, TimingFunction::Linear, Fill::Both);
	let go = |ui: &mut stencil_ui::Ui<Tern>, node: NodeId, base: f32| {
		let at = |x: &f64| Frame::new().set(Property::Transform, translate(f64::from(base) + x, 0.0));
		ui.animate(node, frames(curve.iter().map(at)), t)
	};
	// A card wears its plane's zoom as its transform: it slides by its
	// `translate`, which carries that along.
	let go_card = |ui: &mut stencil_ui::Ui<Tern>, node: NodeId, base: f32| {
		let at = |x: &f64| {
			Frame::new().set(Property::Translate, format!("{} 0px", px(f64::from(base) + x)))
		};
		ui.animate(node, frames(curve.iter().map(at)), t)
	};
	let mut anims =
		Vec::with_capacity(leaving.len() + coming.len() + leaving_cards.len() + coming_cards.len());
	for node in leaving.into_iter().chain(files) {
		anims.push(go(&mut app.ui, node, slide.to));
	}
	for node in coming {
		anims.push(go(&mut app.ui, node, 0.0));
	}
	for node in leaving_cards {
		anims.push(go_card(&mut app.ui, node, slide.to));
	}
	for node in coming_cards {
		anims.push(go_card(&mut app.ui, node, 0.0));
	}
	let clip = InsetRect {
		top:    Length::ZERO,
		right:  Length::ZERO,
		bottom: Length::ZERO,
		left:   Length::Px(-super::files::room(app)),
		radii:  InsetRect::SQUARE,
	};
	app.ui.style(app.stage.root).set(Property::ClipPath, clip);
	let timer = app.ui.after(ms, |app: &mut Tern| {
		end_motion(app);
		super::files::land(app);
		app.render();
	});
	if let Some(motion) = &mut app.stage.motion {
		motion.anims = anims;
		motion.timer = Some(timer);
	}
}

/// Moves the panes on screen out of the stage's old box `was` (viewport
/// px) into the one it now has, over `ms` ([`glide_spring`]).
///
/// The Files pane took its room or gave it back. Beside a split's new
/// pane, each pane gives way, its box traveling (its grid reflows as it
/// goes); into a closed neighbor's room, each is laid out at its new size
/// at once and uncovered from where it stood. Their content rides the
/// moving edge and the dividers travel with them. A rearrangement under
/// way lands first, the panes setting off from where it showed them (a
/// slide turning around); [`end_motion`] lands this one.
pub fn resize_from(app: &mut Tern, was: gfx::Rect, ms: f64) {
	let now = app.ui.rect(app.stage.root);
	if was == now {
		return;
	}
	// Where each pane shows in the old box: its place there, or where a
	// resize under way has it (one turning around).
	let mut paths: Paths = app.stage.laid.as_ref().map_or_default(|laid| {
		laid
			.panes
			.iter()
			.map(|&(id, to)| (id, Path::kept(to, to)))
			.collect()
	});
	present(app, app.stage.motion.as_ref(), &mut paths, was.size());
	end_motion(app);
	if paths.is_empty() || now.w <= 0.0 || now.h <= 0.0 {
		return;
	}
	// The same, in fractions of the stage now. From rest, as the Files
	// pane's slide beside them, so their edges stay together.
	let scale = Vec2::from(was.size()) / Vec2::from(now.size());
	let off = (was.origin() - now.origin()) / Vec2::from(now.size());
	for (_, p) in &mut paths {
		let from =
			Rect::from_origin_size(off + p.from.origin() * scale, p.from.size() * Size::from(scale));
		*p = Path::kept(from, p.to);
	}
	start_motion(app, &paths, &[], &[], pane_glide(ms), None);
}

/// The spring [`resize_from`] moves the panes on over `ms`, as stiffness
/// and damping: the Files pane's slide rides it beside them, so its edge
/// and theirs stay together.
pub fn glide_spring(ms: f64) -> (f64, f64) {
	let SpringParams { k, c } = pane_glide(ms).spring;
	(k, c)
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
/// middle) for `kind` as hard as `ripples` lets it, restarting one under
/// way; a bell also flashes the pane's edge, the whole of it in a pane with
/// no grid. The center goes in as `--tn-rx`/`--tn-ry` on `.tn-body`, and
/// [`Ripples::Subtle`] adds `.rip-soft`; one timer takes classes and center
/// away. A bell below [`Ripples::Full`] is the flash alone.
fn ripple(
	ui: &mut stencil_ui::Ui<Tern>,
	view: &mut PaneView,
	kind: Ripple,
	at: Option<Vec2>,
	ripples: Ripples,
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
	let distort = match ripples {
		Ripples::Off => false,
		Ripples::Subtle => kind == Ripple::Drop,
		Ripples::Full => true,
	};
	if distort && view.body.grid().is_some() {
		let b = ui.rect(view.inner);
		let at = at.unwrap_or_else(|| b.center());
		ui.style(view.inner)
			.var("--tn-rx", Length::Px(at.x - b.x))
			.var("--tn-ry", Length::Px(at.y - b.y));
		ui.add_class(view.inner, kind.class());
		ui.toggle_class(view.inner, "rip-soft", ripples == Ripples::Subtle);
	}
	let id = view.id;
	let ms = if distort { kind.ms() } else { FLASH_MS };
	view.ripple = Some(ui.after(ms, move |app: &mut Tern| {
		let Tern { ui, stage, .. } = app;
		if let Some(view) = stage.pane_mut(id) {
			view.ripple = None;
			end_ripple(ui, view);
		}
	}));
}

/// Makes `button`, the close button ending a browser or file block's own
/// toolbar (`.tn-bar-x`), close block `id` at once, as the header's does;
/// where the pane wears its header the toolbar's button hides (stage.css).
fn closes(ui: &mut stencil_ui::Ui<Tern>, button: NodeId, id: u64) {
	ui.add_class(button, "tn-bar-x");
	ui.on(button, EventKind::PointerDown, |_app: &mut Tern, ev| ev.stop());
	ui.on(button, EventKind::Click, move |app: &mut Tern, _| {
		super::guard::close(app, super::guard::Target::Pane(id));
	});
}

/// Closes `view`'s edge ring: its agent finished a turn (stage.css
/// `.tn-pane.finished`), restarting one under way; a timer takes it away.
fn finish(ui: &mut stencil_ui::Ui<Tern>, view: &mut PaneView) {
	if view.finish.is_some() {
		end_finish(ui, view);
		// The class comes back on a fresh style, so its run restarts.
		ui.flush();
	}
	ui.add_class(view.root, "finished");
	let id = view.id;
	view.finish = Some(ui.after(FINISH_MS, move |app: &mut Tern| {
		let Tern { ui, stage, .. } = app;
		if let Some(view) = stage.pane_mut(id) {
			view.finish = None;
			ui.remove_class(view.root, "finished");
		}
	}));
}

/// Takes `view`'s finished turn's ring away early.
fn end_finish(ui: &mut stencil_ui::Ui<Tern>, view: &mut PaneView) {
	if let Some(timer) = view.finish.take() {
		ui.cancel_timer(timer);
		ui.remove_class(view.root, "finished");
	}
}

/// Takes `view`'s ripple and bell flash away.
fn end_ripple(ui: &mut stencil_ui::Ui<Tern>, view: &PaneView) {
	ui.remove_class(view.root, "bell");
	for class in [Ripple::Bell.class(), Ripple::Drop.class(), "rip-soft"] {
		ui.remove_class(view.inner, class);
	}
	ui.style(view.inner)
		.clear_var("--tn-rx")
		.clear_var("--tn-ry");
}

/// Ripples pane `id`'s terminal from viewport point (`x`, `y`), where
/// files dropped onto it went in ([`super::files::drag`]); with
/// [`Ripples::Off`] nothing happens, so a bell's flash under way stays.
pub fn drop_ripple(app: &mut Tern, id: u64, x: f32, y: f32) {
	let Tern { ui, stage, session, .. } = app;
	let ripples = session.settings.ripples;
	if ripples == Ripples::Off {
		return;
	}
	if let Some(view) = stage.pane_mut(id) {
		ripple(ui, view, Ripple::Drop, Some(Vec2::new(x, y)), ripples);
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
	for root in motion.lifted {
		if app.ui.contains(root) {
			app.ui.remove_class(root, "flying");
		}
	}
	for ghost in motion.ghosts {
		app.ui.remove(ghost);
	}
	if motion.slide.is_some() {
		app.ui.style(app.stage.root).clear(Property::ClipPath);
	}
}

/// Marks the stage's edges pane `root` reaches where it lands (`at`, in
/// fractions of the stage; `None`: none, off the split): `.edge-l`,
/// `.edge-t`, `.edge-r` and `.foot`. A card's corners round there only,
/// square between two panes (`style.css`), and the dock layout runs a pane's
/// wash on down under the dock from the foot (`dock.css`).
fn edges(ui: &mut stencil_ui::Ui<Tern>, root: NodeId, at: Option<Rect>) {
	let reach = |f: fn(Rect) -> bool| at.is_some_and(f);
	ui.toggle_class(root, "edge-l", reach(|r| r.x < 1e-3));
	ui.toggle_class(root, "edge-t", reach(|r| r.y < 1e-3));
	ui.toggle_class(root, "edge-r", reach(|r| r.x + r.w > 1.0 - 1e-3));
	ui.toggle_class(root, "foot", reach(|r| r.y + r.h > 1.0 - 1e-3));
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
				<div class="tn-div" title={tr!("stage.stage.drag_to_resize_double_click_to_even")}
					on:pointerdown={move |app: &mut Tern, ev| drag_start(app, split, ev)}
					on:pointermove={drag_move}
					on:pointerup={drag_end}
					on:pointercancel={drag_end}
					on:dblclick={move |app: &mut Tern, _| { app.session.set_ratio(split, 0.5, floor(app)); sync(app); }}/>
			);
			ui.add_class(r.root, if d.axis == Axis::Row { "row" } else { "col" });
			// Its line and grab area straddle the panes' shared edge: a web
			// page drawn above the window leaves them showing and in reach
			// rather than going under a blurred still for that sliver.
			ui.set_native_hole(r.root, true);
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
	let Some(cell) = cell(app) else {
		return Floor::NONE;
	};
	let tab = app.session.tab();
	let head = app
		.stage
		.panes
		.iter()
		.filter(|v| tab.is_some_and(|t| t.root.contains(v.id)))
		.map(|v| app.ui.box_size(v.bar).h)
		.fold(0.0, f32::max);
	let gfx::Size { w, h } = app.ui.box_size(app.stage.root);
	Floor::new(
		gfx::Size::new(MIN_COLS * cell.w, MIN_ROWS.mul_add(cell.h, head)),
		gfx::Size::new(w, h),
	)
}

/// Makes room for panes at their floor before their grids follow layout.
pub fn fit_floor(app: &mut Tern) {
	if app.session.fit(floor(app)) {
		sync(app);
		app.ui.flush();
	}
}

/// The cell a grid measured: the focused grid's, else any grid's.
///
/// None before one did. A grid that never laid out draws nothing until it
/// has a cell, and showing it measures its own: one laid out out of sight
/// (a pane warming up, a parked pane sitting for its card's face) takes
/// this one ([`Grid::adopt_cell`]), as the overview's darkroom does
/// (`thumbs`).
pub fn measured(app: &Tern) -> Option<Cell> {
	app.session
		.focus_id()
		.and_then(|id| app.stage.grid(id))
		.and_then(Grid::cell)
		.or_else(|| app.stage.panes.iter().find_map(|v| v.body.grid()?.cell()))
}

/// The terminal cell (width, height px) a grid measured ([`measured`]).
pub fn cell(app: &Tern) -> Option<Size> {
	measured(app).map(Cell::size)
}

/// Starts dragging split `split`'s divider.
fn drag_start(app: &mut Tern, split: u64, ev: &mut Event) {
	let divider = app.session.tab().and_then(|t| {
		let (_, dividers) = t.root.layout(crate::layout::FULL);
		dividers.into_iter().find(|d| d.split == split)
	});
	let Some(d) = divider else {
		return;
	};
	ev.prevent();
	ev.stop();
	app.ui.set_pointer_capture(ev.current);
	app.ui.add_class(ev.current, "dragging");
	// `.sizing`: the panes' grid sizes show while it drags (stage.css).
	app.ui.add_class(app.stage.root, "sizing");
	app.stage.drag = Some(Drag { split, axis: d.axis, area: d.area, to: None });
}

/// Follows the pointer with the dragged divider: notes the ratio for the
/// next frame ([`drag_apply`]). Reads the stage's box as last laid out, so
/// the moves queued between frames lay nothing out.
fn drag_move(app: &mut Tern, ev: &mut Event) {
	let Some(d) = app.stage.drag.as_mut() else {
		return;
	};
	let r = app.ui.rect_now(app.stage.root);
	if r.w <= 0.0 || r.h <= 0.0 {
		return;
	}
	d.to = Some(match d.axis {
		Axis::Row => ((ev.x - r.x) / r.w - d.area.x) / d.area.w,
		Axis::Column => ((ev.y - r.y) / r.h - d.area.y) / d.area.h,
	});
}

/// Moves the dragged divider to the ratio its pointer last asked for.
fn drag_apply(app: &mut Tern) {
	let Some((split, ratio)) = app
		.stage
		.drag
		.as_mut()
		.and_then(|d| Some((d.split, d.to.take()?)))
	else {
		return;
	};
	app.session.set_ratio(split, ratio, floor(app));
	sync(app);
}

/// Ends a divider drag (released or canceled) where the pointer last took
/// it.
fn drag_end(app: &mut Tern, ev: &mut Event) {
	// Still dragging: the last move lands without the arrangement's motion.
	drag_apply(app);
	if app.stage.drag.take().is_some() {
		app.ui.remove_class(ev.current, "dragging");
		app.ui.remove_class(app.stage.root, "sizing");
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

/// Whether the window names its panes' directories itself: the widget bar's
/// Directory widget (the focused pane's; the quick terminal has no bar, and
/// a bar put away shows none), or headers on `tab`'s panes.
fn places_shown(app: &Tern, tab: Option<&Tab>) -> bool {
	let settings = &app.session.settings;
	(!app.is_quick()
		&& !settings.widgets_hidden
		&& crate::widgets::holds(&settings.widgets, crate::widgets::Builtin::Cwd))
		|| tab.is_some_and(|t| settings.pane_headers.shows(t.laid().len() > 1))
}

/// Supplies the composer's directory ([`stencil_surface::Env::place`]) only
/// when the window doesn't already name it. The stage borrows the place it
/// built for the pane header; the clock and fit needn't even build it when
/// hidden.
fn composer_place<P>(shown: bool, place: impl FnOnce() -> P) -> Option<P> {
	(!shown).then(place)
}

/// Syncs a pane's header (`studio`: titled as a window title, like the
/// studio layout's tabs, [`Pane::caption`]): the title, the directory as
/// `place` names it unless the title already says it (a `lone` pane's
/// hidden title says nothing), and the directory's `git` part.
fn sync_head(
	ui: &mut stencil_ui::Ui<Tern>,
	view: &mut PaneView,
	pane: &Pane,
	place: &Place,
	git: Option<Summary>,
	zoomed: bool,
	lone: bool,
	studio: bool,
	float: Option<bool>,
) {
	let size = pane
		.term
		.as_ref()
		.map_or_default(|t| (t.screen().cols(), t.screen().rows()));
	// A browser block's header names its site where a shell's names its
	// directory.
	let web = pane.page();
	let file = pane.file().map(|b| FileHead {
		dirty:   b.dirty,
		preview: b.preview,
		saving:  view.body.file().is_some_and(FileView::saving),
		facts:   view.body.file().map_or_default(FileView::summary),
		icon:    b.glyph().icon(),
	});
	// The process table and Carly have no directory to name; a file block's
	// toolbar names its location, a git block's its branch, a SQLite block's
	// its database.
	let (cwd, path) = if pane.file().is_some()
		|| pane.procs().is_some()
		|| pane.screen().is_some()
		|| pane.is_carly()
		|| pane.git().is_some()
		|| pane.sqlite().is_some()
		|| pane.notebook().is_some()
		|| pane.profile().is_some()
		|| pane.disasm().is_some()
	{
		(String::new(), String::new())
	} else if let Some(web) = web {
		let site = web.site();
		(site.clone(), site)
	} else {
		(place.label.clone(), place.path.clone())
	};
	let head = Head {
		title: if studio {
			pane.caption(&place.label)
		} else {
			pane.label()
		},
		cwd,
		path,
		size,
		busy: pane.busy(),
		failed: pane
			.commands
			.last
			.as_ref()
			.map(|l| l.status)
			.filter(|&s| s != 0 && pane.commands.running.is_none()),
		zoomed,
		float,
		lone,
		agent: pane.is_agent(),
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
		Some(f) if f.dirty => tr!("stage.stage.file_block_edited", head_title = head.title.as_str()),
		Some(_) => tr!("stage.stage.file_block", head_title = head.title.as_str()),
		None if web.is_some() => tr!("stage.stage.browser_block").into_owned(),
		None if pane.procs().is_some() => tr!("stage.stage.task_manager_block").into_owned(),
		None if pane.screen().is_some() => tr!("stage.stage.screen_block").into_owned(),
		None if pane.git().is_some() => tr!("stage.stage.git_block").into_owned(),
		None if pane.sqlite().is_some() => {
			tr!("stage.stage.sqlite_block", head_title = head.title.as_str(),)
		},
		None if pane.notebook().is_some() => {
			tr!("stage.stage.notebook_block", head_title = head.title.as_str(),)
		},
		None if pane.profile().is_some() => {
			tr!("stage.stage.profile_block", head_title = head.title.as_str(),)
		},
		None if pane.disasm().is_some() => format!("Disassembler: {}", head.title),
		None if pane.is_carly() => tr!("stage.stage.carly_block").into_owned(),
		None if pane.is_workplane() => tr!("stage.stage.workplane").into_owned(),
		None if pane.is_chooser() => tr!("stage.stage.block_chooser").into_owned(),
		None if pane.is_search() => String::from("Project Search"),
		None if head.agent => tr!("stage.stage.agent_block").into_owned(),
		None => tr!("stage.stage.shell_block").into_owned(),
	};
	ui.set_attr(view.root, "aria-label", label);
	ui.toggle_class(view.title, "preview", head.file.as_ref().is_some_and(|f| f.preview));
	ui.set_text(view.title, &head.title);
	if let Some(f) = head.file.as_ref().filter(|f| f.dirty || f.saving) {
		let dot = ui!(ui, view.title => <span class="tn-dirty" role="img"/>).root;
		ui.toggle_class(dot, "saving", f.saving);
		ui.set_attr(
			dot,
			"aria-label",
			if f.saving {
				tr!("stage.stage.saving")
			} else {
				tr!("stage.stage.edited")
			},
		);
		ui.set_attr(
			dot,
			"title",
			if f.saving {
				tr!("stage.stage.saving_progress")
			} else {
				tr!("stage.stage.unsaved_changes")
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
	ui.set_attr(view.cwd, "title", head.path.clone());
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
		ui!(ui, view.status => <span class="tn-kind" title={tr!("stage.stage.agent_block_a")}><i:sparkle/>{tr!("stage.stage.agent")}</span>);
	}
	if head.busy {
		StatusDot::new(DotState::Live)
			.title(&tr!("stage.stage.running"))
			.mount(ui, view.status);
	} else if let Some(status) = head.failed {
		ui!(ui, view.status => <span class="tn-exit">{tr!(
			"stage.stage.exit",
			status = status,
		)}</span>);
	}
	ui.clear_children(view.zoom);
	let keys = Command::Zoom.shortcut();
	let (icon, label, name) = match head.float {
		Some(true) => (
			stencil_tern_icons::Icon::Shrink,
			tr!("stage.stage.restore_picture_in_picture", keys = AsRef::<str>::as_ref(&keys)),
			tr!("stage.stage.restore_picture_in_picture_2"),
		),
		Some(false) => (
			stencil_tern_icons::Icon::Expand,
			tr!("stage.stage.expand_picture_in_picture", keys = AsRef::<str>::as_ref(&keys)),
			tr!("stage.stage.expand_picture_in_picture_2"),
		),
		None if head.zoomed => (
			stencil_tern_icons::Icon::Shrink,
			tr!("stage.stage.restore_pane", keys = AsRef::<str>::as_ref(&keys),),
			tr!("stage.stage.restore_pane_2"),
		),
		None => {
			(stencil_tern_icons::Icon::Expand, Command::Zoom.title(), tr!("stage.stage.zoom_block"))
		},
	};
	Component::<Tern>::mount(icon, ui, view.zoom);
	ui.set_attr(view.zoom, "title", label);
	ui.set_attr(view.zoom, "aria-label", name);
	ui.toggle_class(view.zoom, "on", head.zoomed || head.float == Some(true));
	ui.clear_children(view.pipb);
	let pip = Command::Pip.shortcut();
	let (icon, label, name) = if head.float.is_some() {
		(
			stencil_tern_icons::Icon::PipExit,
			tr!("stage.stage.return_to_split", pip = AsRef::<str>::as_ref(&pip),),
			tr!("stage.stage.return_to_split_2"),
		)
	} else {
		(stencil_tern_icons::Icon::Pip, Command::Pip.title(), tr!("stage.stage.picture_in_picture"))
	};
	Component::<Tern>::mount(icon, ui, view.pipb);
	ui.set_attr(view.pipb, "title", label);
	ui.set_attr(view.pipb, "aria-label", name);
	view.head = Some(head);
}

/// Syncs a pane's exit or error card (an exit's detail: where, as `place`
/// names it). On the phone shell (`phone`) the scrollback stays at full
/// contrast and the card is the exit line and recover bar instead
/// ([`exit_bar`]).
fn sync_card(
	ui: &mut stencil_ui::Ui<Tern>,
	view: &mut PaneView,
	pane: &Pane,
	place: &Place,
	phone: bool,
) {
	let card = match (&pane.error, pane.exited) {
		(Some(error), _) => Card::Error(error.clone(), pane.plugin.is_some()),
		(None, Some(status)) => Card::Exited(status, place.label.clone()),
		(None, None) => Card::None,
	};
	let ended = card != Card::None;
	if phone && ended {
		place_exit_line(ui, view, pane);
	}
	if view.shown.as_ref() == Some(&card) && ui.has_class(view.root, "ta-exited") == (phone && ended)
	{
		return;
	}
	ui.clear_children(view.card);
	ui.toggle_class(view.root, "ended", ended);
	ui.toggle_class(view.root, "ta-exited", phone && ended);
	if phone && ended {
		exit_bar(ui, view, pane, &card);
		place_exit_line(ui, view, pane);
		view.shown = Some(card);
		return;
	}
	let id = view.id;
	let (title, detail, retry) = match &card {
		Card::None => {
			view.shown = Some(card);
			return;
		},
		Card::Exited(status, cwd) => (
			tr!("stage.stage.shell_exited_with_code", status = *status,),
			cwd.clone(),
			tr!("stage.stage.restart"),
		),
		Card::Error(error, block) => (
			if *block {
				tr!("stage.stage.could_not_start_block").into_owned()
			} else {
				tr!("stage.stage.could_not_start_shell").into_owned()
			},
			error.clone(),
			tr!("stage.stage.retry"),
		),
	};
	ui!(ui, view.card =>
		<div class="tn-card" role="alert">
			<span class="tn-card-ic"><i:warn/></span>
			<div class="tn-card-t">{title}</div>
			<div class="tn-card-s">{detail}</div>
			<div class="tn-card-row">
				<button class="btn sm" on:click={move |app: &mut Tern, _| { app.session.retry(id); app.render(); }}>
					<i:refresh/>{retry}<Kbds keys={&["↵"]}/>
				</button>
				<button class="btn sm quiet" on:click={move |app: &mut Tern, _| { super::guard::close(app, super::guard::Target::Pane(id)); }}>
					{tr!("stage.stage.close")}<Kbds keys={&Command::ClosePane.keys()}/>
				</button>
			</div>
		</div>
	);
	view.shown = Some(card);
}

/// The phone's exit line and recover bar for `card` in pane `view`'s card
/// host ([`super::term_run::exit_card`]).
fn exit_bar(ui: &mut stencil_ui::Ui<Tern>, view: &PaneView, pane: &Pane, card: &Card) {
	let error = match card {
		Card::Error(error, _) => Some(error.as_str()),
		Card::Exited(..) | Card::None => None,
	};
	super::term_run::exit_card(ui, view.card, view.id, pane, error);
}

/// Puts the phone's exit line on the row where the ended screen's cursor
/// stopped, just under the shell's last words; with no cursor in sight it
/// sits low, over the recover bar (`.low`).
fn place_exit_line(ui: &mut stencil_ui::Ui<Tern>, view: &mut PaneView, pane: &Pane) {
	let Some(line) = ui
		.children(view.card)
		.first()
		.copied()
		.filter(|&n| ui.has_class(n, "ta-exit-line"))
	else {
		return;
	};
	let row = pane
		.ended
		.as_ref()
		.and_then(|t| t.screen().cursor_cell())
		// Under the row the cursor stopped on, which the shell's last prompt
		// may hold.
		.map(|(row, _)| row.saturating_add(1));
	let origin = ui.rect(view.root).y;
	let top = row
		.zip(view.body.grid_mut())
		.and_then(|(row, grid)| grid.cell_rect(ui, row, 0, 1))
		.map(|cell| cell.y - origin);
	ui.toggle_class(line, "low", top.is_none());
	if let Some(top) = top {
		ui.style(line).set(Property::Top, top);
	}
}

/// What remote program pane `id` waits on from its host: its screen, which
/// streams in after the host attached (a long agent session's takes a
/// while), or the host itself while its link is stalled or reconnecting
/// (the pane keeps showing what it had, the latest message and the composer
/// included). Nothing for a local pane, an ended one or a block.
fn wait_of(session: &Session, id: u64) -> Option<Wait> {
	use crate::session::hosts::HostState;
	let host = session.remote_host_of(id)?;
	let pane = session
		.pane(id)
		.filter(|p| p.body.is_program() && p.alive())?;
	let screen = pane.term.is_none();
	let link = matches!(host.link.state, HostState::Stalled | HostState::Reconnecting { .. });
	(screen || link).then(|| Wait { host: host.name.clone(), screen, link })
}

/// Syncs what a pane waits on from its host (`.tn-wait`): placeholder lines
/// where its screen has not come, and a chip naming the work. Both show
/// after a beat (`stage.css`), so a quick answer never flashes them.
fn sync_wait(ui: &mut stencil_ui::Ui<Tern>, view: &mut PaneView, wait: Option<Wait>) {
	if view.waited == wait {
		return;
	}
	ui.clear_children(view.wait);
	if let Some(w) = &wait {
		if w.screen {
			ui!(ui, view.wait =>
				<div class="tn-wait-sk" aria-hidden="true">
					<span class="sk"/><span class="sk"/><span class="sk"/>
					<span class="sk"/><span class="sk"/><span class="sk"/>
				</div>
			);
		}
		let say = if w.link {
			tr!("stage.stage.reconnecting_to", w_host = w.host.as_str())
		} else {
			tr!("stage.stage.loading_from", w_host = w.host.as_str())
		};
		let chip = ui!(ui, view.wait =>
			<div class="tn-wait-chip" role="status" title={say.clone()}>
				<span class="tn-hdot busy" aria-hidden="true"/>
				<span class="tn-wait-say">{say}</span>
			</div>
		)
		.root;
		// The phone says a lost link in its own words (`super::link`).
		ui.toggle_class(chip, "link", w.link);
	}
	view.waited = wait;
}

/// Syncs a pane's program status or legacy progress bar.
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

/// Gives the keyboard back after a transient surface closes.
///
/// The surface is an overlay, popover, dialog or sheet. Focus goes to `prev`
/// (what held focus when it opened) while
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
	if super::account::is_shown(app)
		|| palette::is_open(app)
		|| menus::is_open(app)
		|| find::has_focus(app)
		|| super::inbox::is_open(app)
		|| super::needs::focused(app)
		|| super::peek::is_open(app)
		|| super::park::raised(app)
		|| super::quicklook::is_open(app)
		|| super::draft::is_open(app)
		|| super::lightbox::is_open(app)
		|| super::annotate::is_open(app)
		|| super::glass::is_open(app)
		|| super::hosts::popover_open(app)
		|| super::prefs::has_focus(app)
		|| super::files::has_focus(app)
		|| super::phone_sheet::is_open(app)
		|| super::term_run::holds_keys(app)
	{
		return;
	}
	if super::carly::is_open(app)
		&& app
			.ui
			.focused()
			.is_some_and(|f| app.ui.closest(f, "#carly").is_some())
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
	// A touch client's keyboard is the user's to raise: its panes take
	// focus only while the user types (`softkeys`).
	if !super::softkeys::may_focus(app) {
		super::softkeys::let_go(app);
		return;
	}
	let Some(id) = app.session.focus_id() else {
		return;
	};
	// A shown field or dialog outside the panes (the find bar, a sheet, the
	// close question over the panel), or in the focused block, keeps the
	// keys; one left in another block (a task-manager block's filter) or
	// hidden with its surface gives them up.
	let mine = app.stage.pane_root(id);
	let held_elsewhere = app.ui.focused().is_some_and(|f| {
		let pane = app.ui.closest(f, ".tn-pane");
		let field = app.ui.closest(f, "input,textarea").is_some() && !app.ui.has_class(f, "tv-input");
		(field
			|| app
				.ui
				.closest(f, ".mdl-layer,[role='dialog'][aria-modal='true']")
				.is_some())
			&& (pane.is_none() || pane == mine)
			&& app.ui.rect(f).w > 0.0
	});
	if held_elsewhere {
		return;
	}
	// A crashed page filling the pane takes the keys for its runner, whatever
	// block it covers; one in the transcript keeps them once clicked.
	if let Some(view) = app.stage.crash_page(id) {
		view.focus_crash(&mut app.ui);
		return;
	}
	if app
		.stage
		.surfaces(id)
		.is_some_and(|views| views.crash_focused(&app.ui))
	{
		return;
	}
	// A `doc` being edited (an omp plan) holds the keys until Escape or a
	// press outside ends the editing: a frame arriving meanwhile must not
	// take them back, which would end it.
	if app
		.stage
		.surfaces(id)
		.is_some_and(|views| views.doc_editing(&app.ui))
	{
		return;
	}
	// A chat's tray holds the keys once omp moved them there; a key it
	// leaves hands them back ([`super::surface::tray_key`]).
	if app
		.stage
		.surfaces(id)
		.is_some_and(|views| views.tray_focused(&app.ui))
	{
		return;
	}
	// omp's Work Tape keeps the keys while it shows, whatever took them (a
	// press beside its controls): its own ←→↑↓, ↵ and Esc, nothing for the
	// program under it.
	if app
		.stage
		.surfaces(id)
		.is_some_and(|views| views.hold_tape(&mut app.ui))
	{
		return;
	}
	// A git block: its commit list takes the keys unless something in the
	// block holds them.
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
	if let Some(view) = stage.sqlite(id) {
		// A SQLite block: its area takes the keys unless something in the
		// block (a field, the grid, its bar) holds them.
		if !view.holds_focus(ui) {
			view.focus(ui);
		}
		return;
	}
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
	if let Some(view) = stage.canvas(id) {
		// A canvas block: its canvas takes the keys unless something in the
		// block (its text editor, its chrome) holds them.
		if !view.holds_focus(ui) {
			view.focus(ui);
		}
		return;
	}
	if let Some(view) = stage.workplane(id) {
		// A Workplane: its plane takes the keys unless its dispatcher holds
		// them.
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
	if let Some(view) = stage.disasm(id) {
		// A disassembler block: its workspace takes the keys unless an
		// inner input (modal, filter, REPL) holds them.
		if !view.holds_focus(ui) {
			view.focus(ui);
		}
		return;
	}
	if let Some(view) = stage.chooser(id) {
		// A chooser block: its filter takes the keys unless something in
		// the block (the Settings link) holds them.
		if !view.holds_focus(ui) {
			view.focus(ui);
		}
		return;
	}
	if let Some(view) = stage.search(id) {
		if !view.holds_focus(ui) {
			view.focus(ui);
		}
		return;
	}
	if let Some(view) = stage.explorer(id) {
		if !view.holds_focus(ui) {
			view.focus(ui);
		}
		return;
	}
	if let Some(view) = stage.carly(id) {
		// A Carly block: its field takes the keys unless something in the
		// block (a disclosure, a bubble's selection) holds them.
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

/// Fits a frame once it is laid out ([`stencil_window::Doc::fit`]).
///
/// Fits every visible pane's views and grid ([`super::surface::fit`]) and file
/// block ([`super::file::fit`]); the tab bar shows a grid size that changed
/// in the same frame.
///
/// Every grid finds its size first ([`super::surface::plan`]) and the
/// terminals take theirs together ([`resize`]) before any pane draws: each
/// rewraps its whole scrollback, so a frame resizing several panes (a
/// window drag) waits for the slowest of them, not for all in turn.
pub fn fit(app: &mut Tern) {
	use std::hash::{Hash, Hasher};

	let _span = tracing::trace_span!("stage_fit").entered();
	super::banners::place(app);
	let visible = drawn(app);
	let typed = typed_in(app, keyed(app));
	let places = places_shown(app, shown(app));
	let shown = super::surface::Cx::of(app, true);
	let window_context = shown.fit_context();
	let context = |pane: &Pane, run_code: bool| {
		let mut hash = stencil_hash::hasher();
		// Raw inputs to PaneCx: session.version covers git, pulls and profiles;
		// the terminal key covers the surface title and paste mode.
		(
			window_context,
			places,
			typed == Some(pane.id),
			run_code,
			pane.term.is_some(),
			&pane.dir.path,
			&pane.dir.host,
			&pane.title,
			&pane.agent.command,
			pane.commands.running.as_ref().map(|run| run.line.as_str()),
		)
			.hash(&mut hash);
		hash.finish()
	};
	let mut asks = Vec::new();
	let mut resized = false;
	let Tern { ui, session, stage, .. } = app;
	let version = session.version;
	let visible_set: HashSet<u64> = visible.iter().copied().collect();
	let mut plans = Vec::new();
	for view in &mut stage.panes {
		let Some(grid) = view
			.body
			.grid_mut()
			.filter(|_| visible_set.contains(&view.id))
		else {
			view.surfaces.clear_fit();
			continue;
		};
		let Some(pane) = session.pane(view.id) else {
			view.surfaces.clear_fit();
			continue;
		};
		let Some(term) = pane.term.as_ref().or(pane.ended.as_ref()) else {
			view.surfaces.clear_fit();
			continue;
		};
		let live = pane.term.is_some();
		if view
			.surfaces
			.reuse_fit(ui, term, version, live, || context(pane, super::runs::here(session, view.id)))
		{
			continue;
		}
		let planned = super::surface::plan(ui, grid, &view.surfaces, term, &shown, live);
		plans.push((view.id, planned));
	}
	if !plans.is_empty() {
		resize(session, &plans);
	}
	for view in &mut stage.panes {
		let Some(grid) = view
			.body
			.grid_mut()
			.filter(|_| visible_set.contains(&view.id))
		else {
			continue;
		};
		let prep = plans
			.iter()
			.find(|(id, _)| *id == view.id)
			.map(|(_, planned)| {
				(
					*planned,
					session
						.pane(view.id)
						.and_then(|p| composer_place(places, || session.place(p))),
					super::runs::here(session, view.id),
					session.chat_tags(view.id),
					session.shows_checkout(view.id),
				)
			});
		let Some(pane) = session.pane_mut(view.id) else {
			continue;
		};
		let focused = typed == Some(view.id);
		if let Some((planned, place, run_code, tags, checkout)) = prep {
			let caption = pane.label();
			let me = super::surface::PaneCx {
				id: view.id,
				dir: pane.dir.path.clone(),
				focused,
				caption: &caption,
				place: place.as_ref(),
				run_code,
				attach: super::surface::attaches(pane),
				profile: &tags.profile,
				pull: tags.pull.as_ref(),
				git: tags.git.as_ref(),
				checkout,
			};
			let context = context(pane, run_code);
			if let Some(term) = pane.term.as_mut().or(pane.ended.as_mut()) {
				let done = super::surface::finish(
					ui,
					grid,
					&mut view.surfaces,
					term,
					&me,
					&shown,
					planned,
					&mut asks,
				);
				resized |= done.resized;
				if done.settled {
					view.surfaces.record_fit(ui, term, version, context);
				}
			}
		}
		super::tmux::fit(ui, &mut view.tmux, view.inner, grid, pane, focused, &shown, &mut asks);
	}
	super::surface::answer(app, asks);
	fit_warm(app, &shown);
	if resized {
		super::tabbar::sync(app);
	}
	super::file::fit(app, &visible);
	// The git blocks' file views fit as the file blocks' do.
	for git in app.stage.gits_mut() {
		git.editor.fit(&mut app.ui);
	}
	super::explorer::fit_all(app);
	super::carly::block::fit(app);
	// The composer as the frame laid it out, for the host's text system.
	super::composer::publish(app);
	// Then the typing held while an agent started goes into it.
	super::composer::release(app);
}

/// Gives the live panes the sizes their grids planned
/// ([`stencil_termview::Resize::apply`]). The caller starts rewrapping
/// immediately, with idle interactive workers helping when several panes
/// resize.
fn resize(session: &mut Session, plans: &[(u64, super::surface::Planned)]) {
	use stencil_thread::Qos;
	let jobs: Vec<_> = session
		.panes
		.iter_mut()
		.filter_map(|pane| {
			let (_, planned) = plans.iter().find(|(id, _)| *id == pane.id)?;
			Some((pane.term.as_mut()?, planned.fit.resize?))
		})
		.collect();
	let _span =
		(jobs.len() > 1).then(|| tracing::trace_span!("pane_resizes", count = jobs.len()).entered());
	stencil_thread::fan_out(Qos::Interactive, jobs, |(term, resize)| resize.apply(term));
}

/// Whether a visible pane has surface work to run on the next frame drawn.
pub(super) fn frame_pending(app: &Tern) -> bool {
	app.stage.panes.iter().any(|view| {
		!view.surfaces.is_empty()
			&& !app.ui.has_class(view.root, "off")
			&& view.surfaces.frame_pending(&app.ui)
	})
}

/// Advances the stage one tick; returns whether frames are needed.
///
/// Shows the session's tab once a lagging switch is due ([`catch_up`],
/// here before the frame's animation tick, so the strip's motion holds over
/// this frame), steps the grids
/// (blinks, glides, echo predictions) and syncs the visible panes' surface
/// views; returns whether frames are needed.
pub fn tick(app: &mut Tern) -> bool {
	let _span = tracing::trace_span!("stage_tick").entered();
	drag_apply(app);
	// The document clock reads the frame's time already.
	if app
		.stage
		.lag
		.as_ref()
		.is_some_and(|lag| app.ui.now >= lag.due)
	{
		catch_up(app);
	}
	let mut frames = warm(app);
	let visible = drawn(app);
	let visible_set: HashSet<u64> = visible.iter().copied().collect();
	let typed = typed_in(app, keyed(app));
	let places = places_shown(app, shown(app));
	let window = app.session.window_focused;
	let shown = super::surface::Cx::of(app, true);
	let Tern { ui, session, stage, .. } = app;
	for view in &mut stage.panes {
		if !visible_set.contains(&view.id) {
			continue;
		}
		if let Some(cover) = &mut view.crash {
			let now = ui.now;
			match cover.view.tick(ui, now) {
				Some(due) if due <= now => frames = true,
				Some(due) => ui.wake_at(due),
				None => {},
			}
			if !cover.view.crashed()
				&& let Some(cover) = view.crash.take()
			{
				drop(cover.view.unmount(ui));
				ui.remove(cover.root);
			}
		}
		let Some(grid) = view.body.grid_mut() else {
			continue;
		};
		// Remote panes echo predictively while their link is slow, never a
		// password: its program doesn't echo it.
		let password = session
			.pane(view.id)
			.and_then(|p| p.term.as_ref())
			.is_some_and(stencil_term::Terminal::password_input);
		let echo = session
			.pane_rtt(view.id)
			.filter(|_| !password)
			.map(|rtt| stencil_termview::predict::Echo { srtt: rtt.as_secs_f64() * 1000.0 });
		grid.set_echo(echo);
		// This window's own PTYs (headless runs) say nothing when a prompt
		// starts; the daemon's panes wake the window ([`super::secure`]).
		grid.set_password_input(ui, password);
		let term = session.pane_mut(view.id).and_then(|p| p.term.as_mut());
		frames |= grid.tick(ui, term, window);
		if let Some(pane) = session.pane_mut(view.id) {
			let focused = typed == Some(view.id);
			frames |= super::tmux::tick(ui, &mut view.tmux, pane, focused, window, &shown);
		}
		// A pane without a live terminal, one that never had a surface, or
		// whose last one is dropped, has nothing to sync: its place, caption
		// and directory are not worked out.
		let Some(pane) = session.pane(view.id) else {
			continue;
		};
		if pane
			.term
			.as_ref()
			.is_none_or(|t| view.surfaces.is_empty() && t.screen().surfaces().is_empty())
		{
			continue;
		}
		let place = composer_place(places, || session.place(pane));
		let run_code = super::runs::here(session, view.id);
		let tags = session.chat_tags(view.id);
		let checkout = session.shows_checkout(view.id);
		if let Some(pane) = session.pane_mut(view.id) {
			let caption = pane.label();
			let me = super::surface::PaneCx {
				id: view.id,
				dir: pane.dir.path.clone(),
				focused: typed == Some(view.id),
				caption: &caption,
				place: place.as_ref(),
				run_code,
				attach: super::surface::attaches(pane),
				profile: &tags.profile,
				pull: tags.pull.as_ref(),
				git: tags.git.as_ref(),
				checkout,
			};
			if let Some(term) = pane.term.as_mut() {
				frames |= super::surface::tick(ui, grid, &mut view.surfaces, term, &me, &shown);
			}
		}
	}
	app.stage.in_tick = false;
	frames |= super::surface_media::tick(app);
	frames |= super::file::tick(app, &visible, window);
	frames |= super::sqlite::tick(app, window);
	frames |= super::notebook::tick(app, window);
	frames |= super::explorer::tick_all(app, window);
	frames
}

/// The grid size of every visible pane (automation state).
pub fn sizes(app: &Tern) -> Vec<(u64, u16, u16)> {
	drawn(app)
		.into_iter()
		.filter_map(|id| {
			let t = app.session.pane(id)?.term.as_ref()?;
			Some((id, t.screen().cols(), t.screen().rows()))
		})
		.collect()
}

#[cfg(test)]
mod tests;
