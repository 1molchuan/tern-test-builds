//! A git block's commit graph: search bar, resizable column header and the
//! virtualized history.
//!
//! The history is one tall scroller whose spacer is as high as every row;
//! a small pool of absolutely positioned rows shows the visible window
//! (plus overscan) and is refilled as it scrolls, so 100 000 commits cost
//! the same DOM as forty. Row `i` always lands in pool slot `i % pool`, so a
//! scroll only refills the rows that entered the window.
//!
//! Rows, top to bottom: the working-tree rows (the main worktree when
//! dirty, then every linked worktree with changes, each tied to its `HEAD`
//! row by a dashed line), the commits (ref chips, lanes, message, author,
//! date, SHA) and a footer (paging, end of history, the empty and loading
//! states). Selecting the main working tree's row shows the Files pane's
//! Changes tab ([`super::changes::show`]); a linked worktree's opens a git
//! block on it. Each commit row paints its own band of lanes from
//! [`stencil_git::graph::Row`]: a line between lanes runs horizontally at
//! the node's height and turns into the other lane's vertical with a
//! rounded corner; dots, hollow merge rings, avatars at the start of an
//! author's run, an accent halo on `HEAD` and a dashed ring on unpushed
//! commits; behind the node a faint band of its lane color runs to the
//! column's edge, where the message cell's lane bar closes it.
//!
//! Keyboard: the history scroller is the block's focus home (one Tab stop,
//! `role="grid"`). J/K ↓/↑ and Space are the window's git keys; on the
//! focused list Home / End select the newest / oldest loaded commit, PgUp /
//! PgDn move a page and ⏎ moves focus into the inspector (Esc there comes
//! back). Esc in the search field closes it, focus returning to the list.

use std::{
	cell::Cell,
	ops::Range,
	path::{Path, PathBuf},
	rc::Rc,
	time::Duration,
};

use rustc_hash::FxHashSet;
use stencil_color::{Rgb8, Rgba};
use stencil_git::{
	graph::{Segment, Y},
	model::{Change, Commit, RefKind, RefLabel, Snapshot, short},
	ops::Op,
	repo::Selection,
};
use stencil_icons::Icon;
use stencil_kit::{MenuItem, Theme};
use stencil_ui::{
	Event, EventKind, InlineStyle, Key, NodeId, PaintCx, PointerButton, ScrollBehavior,
	css::{Length, Property as P, TransformFn},
	gfx, ui,
};

use super::{Origin, avatar, fmt, menus, menus::RefTarget, refdrag};
use crate::view::{Tern, stage::Stage};

/// Row height (px).
const ROW_H: f32 = 24.0;
/// Rows rendered above and below the visible window.
const OVERSCAN: usize = 8;
/// Horizontal distance between lanes (px).
const LANE_W: f32 = 18.0;
/// Padding left and right of the lanes (px).
const LANE_PAD: f32 = 8.0;
/// The widest the lanes column sizes itself (px); dragging goes further.
const AUTO_LANES_MAX: f32 = 320.0;
/// Lane line width (px).
const LINE_W: f32 = 2.0;
/// Corner radius where a line turns between lanes (px).
const ELBOW_R: f32 = 6.0;
/// Commit dot radius (px).
const DOT_R: f32 = 5.0;
/// Stroke width of a merge commit's ring (px; its outer radius is
/// [`DOT_R`]).
const RING_W: f32 = 2.0;
/// Lane avatar radius (px; the `.kg-av` disc is twice this).
const AVATAR_R: f32 = 8.0;
/// Width of the lane-colored ring around a lane avatar (px; `.kg-av`'s
/// box shadow).
const AVATAR_RING: f32 = 2.0;
/// Inset of a commit row's lane band from the row's top and bottom (px;
/// `.kg-bar` matches it).
const BAND_INSET: f32 = 3.0;
/// Working-tree node radius (px).
const WIP_R: f32 = 4.5;
/// Dash pattern of working-tree connectors (a period dividing [`ROW_H`]
/// keeps the dashes continuous across rows).
const DASH: [f32; 2] = [2.6, 2.2];
/// Default Branch/Tag column width (px).
const REFS_DEFAULT: f32 = 180.0;
/// Narrowest Branch/Tag column (px).
const REFS_MIN: f32 = 100.0;
/// Narrowest lanes column (px; fits the "Graph" heading).
const LANES_MIN: f32 = 52.0;
/// Default message column width (px).
const MSG_DEFAULT: f32 = 420.0;
/// Narrowest message column (px).
const MSG_MIN: f32 = 160.0;
/// Author column width (px).
const AUTHOR_W: f32 = 150.0;
/// Date column width (px).
const DATE_W: f32 = 96.0;
/// SHA column width (px).
const SHA_W: f32 = 78.0;
/// Horizontal padding inside the Branch/Tag cell (px).
const REFS_PAD: f32 = 14.0;
/// Gap between chips (px).
const CHIP_GAP: f32 = 4.0;
/// Width reserved for the `+N` chip (px).
const MORE_W: f32 = 30.0;
/// Rows from the end at which scrolling pages in older history.
const PAGE_AHEAD: usize = 40;
/// Skeleton rows while the first snapshot loads.
const SKELETON_ROWS: usize = 14;
/// Footer height under the history (paging, end of history) (px).
const FOOT_H: f32 = 56.0;
/// Footer height of the empty-repository card (px).
const EMPTY_H: f32 = 280.0;

/// Lane colors in the light theme (`--lane-N` in `git-graph.css`).
const LANES_LIGHT: [Rgb8; 10] = [
	Rgb8::from_u32(0x3d_6fff),
	Rgb8::from_u32(0xa8_6af4),
	Rgb8::from_u32(0x2f_ae74),
	Rgb8::from_u32(0xe8_552d),
	Rgb8::from_u32(0x16_a3c4),
	Rgb8::from_u32(0xd9_8a0b),
	Rgb8::from_u32(0xe0_457b),
	Rgb8::from_u32(0x5b_8c2a),
	Rgb8::from_u32(0x7c_5cff),
	Rgb8::from_u32(0xb0_703a),
];
/// Lane colors in the dark theme.
const LANES_DARK: [Rgb8; 10] = [
	Rgb8::from_u32(0x5b_8dff),
	Rgb8::from_u32(0xb9_8cff),
	Rgb8::from_u32(0x3e_cf8e),
	Rgb8::from_u32(0xff_7a4d),
	Rgb8::from_u32(0x35_c7e6),
	Rgb8::from_u32(0xf5_b13d),
	Rgb8::from_u32(0xff_6b9e),
	Rgb8::from_u32(0x8f_cf4f),
	Rgb8::from_u32(0x9d_86ff),
	Rgb8::from_u32(0xd9_9a62),
];
/// `--accent` in the light theme.
const ACCENT_LIGHT: Rgb8 = Rgb8::from_u32(0x3d_6fff);
/// `--accent` in the dark theme.
const ACCENT_DARK: Rgb8 = Rgb8::from_u32(0x4f_86ff);

/// Lane color `i` (cycling the palette) for the light or dark theme, as
/// the lane painter and the `--lane-N` custom properties use it.
pub fn lane_color(i: u8, dark: bool) -> Rgba {
	let palette = if dark { &LANES_DARK } else { &LANES_LIGHT };
	palette[usize::from(i) % palette.len()].into()
}

/// A git block's mounted graph.
#[derive(Default)]
pub struct Graph {
	/// `.kg`, the graph root.
	root:     NodeId,
	/// The search field.
	input:    NodeId,
	/// "n of m".
	count:    NodeId,
	/// The header's column track (scrolls horizontally with the rows).
	track:    NodeId,
	/// The history scroller.
	scroller: NodeId,
	/// The full-height spacer holding the pooled rows and the footer.
	spacer:   NodeId,
	/// The footer under the last row.
	foot:     NodeId,
	/// Pooled rows.
	slots:    Vec<Slot>,
	/// What the rows show.
	model:    Option<Model>,
	/// Bumped when history, the repository, the columns or the
	/// working-tree rows' placement change: every slot refills.
	epoch:    u64,
	/// Bumped when only the working-tree rows' labels or counts change
	/// (every poll while files are edited): those rows refill, commit rows
	/// keep their nodes, so a click in progress on one is not lost.
	labels:   u64,
	/// The lane painters draw dark-theme colors.
	dark:     Rc<Cell<bool>>,
	/// Applied column widths and visibility.
	cols:     Option<Cols>,
	/// The footer shown.
	foot_is:  Option<Foot>,
	/// Search was open at the last sync.
	search:   bool,
	/// A column grip being dragged.
	resize:   Option<Resize>,
	/// Viewport height the pool was sized for.
	viewport: f32,
}

/// One pooled row and its cells.
#[derive(Clone, Copy, Debug)]
struct Slot {
	/// `.kg-row`.
	root:   NodeId,
	/// Branch/Tag cell.
	refs:   NodeId,
	/// Lanes cell (painter; lane avatar child).
	lanes:  NodeId,
	/// Message cell.
	msg:    NodeId,
	/// Author cell.
	author: NodeId,
	/// Date cell.
	date:   NodeId,
	/// SHA cell.
	sha:    NodeId,
	/// `(epoch, labels, item)` last filled in (`labels` 0 for commit rows).
	shown:  Option<(u64, u64, usize)>,
	/// In the window (displayed).
	on:     bool,
	/// Applied state classes.
	state:  RowState,
}

/// A row's selection and search classes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RowState {
	/// Selected.
	sel: bool,
	/// A search hit.
	hit: bool,
	/// The current search hit.
	cur: bool,
}

/// What the rows show; a change refills every row.
///
/// Status updates (the working tree changing on every poll) only change
/// [`Self::wips`]: refilling rows then would replace the nodes under a press
/// in progress and lose its click.
struct Model {
	/// [`RepoSession::history`](stencil_git::repo::RepoSession::history)
	/// the rows were built from.
	history: u64,
	/// Working-tree rows on top.
	wips:    Vec<Wip>,
}

/// A working-tree row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Wip {
	/// A linked worktree's root (`None` for the main working tree).
	linked:    Option<PathBuf>,
	/// The worktree name (linked) or the composer summary (main).
	name:      String,
	/// Staged paths (main) or changed paths (linked).
	staged:    usize,
	/// Unstaged paths (main).
	unstaged:  usize,
	/// Conflicted paths (main).
	conflicts: usize,
	/// The lane of the commit it sits on.
	lane:      u16,
	/// That lane's color.
	color:     u8,
	/// The commit row it connects to, when loaded.
	target:    Option<usize>,
}

impl Wip {
	/// Whether `other` sits where this row does (same worktree, lane,
	/// color and target): the connectors crossing commit rows are the same.
	fn placed_like(&self, other: &Self) -> bool {
		self.linked == other.linked
			&& self.lane == other.lane
			&& self.color == other.color
			&& self.target == other.target
	}
}

/// Column widths and visibility.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cols {
	/// Branch/Tag width.
	refs:   f32,
	/// Lanes width.
	lanes:  f32,
	/// Message width (it gives way when the panel is narrow).
	msg:    f32,
	/// Author column shown.
	author: bool,
	/// Date column shown.
	date:   bool,
	/// SHA column shown.
	sha:    bool,
}

impl Cols {
	/// The narrowest row before the graph scrolls sideways (the message
	/// gives way down to [`MSG_MIN`] first).
	fn total(&self) -> f32 {
		let optional = |on: bool, w: f32| if on { w } else { 0.0 };
		self.refs
			+ self.lanes
			+ MSG_MIN
			+ optional(self.author, AUTHOR_W)
			+ optional(self.date, DATE_W)
			+ optional(self.sha, SHA_W)
	}
}

/// A resizable column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Col {
	/// Branch/Tag.
	Refs,
	/// Lanes.
	Lanes,
	/// Message.
	Msg,
}

/// A grip drag in progress: the column, pointer x and width at press.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Resize {
	/// Which column.
	col: Col,
	/// Pointer x at press.
	x0:  f32,
	/// Width at press (px at the graph's zoom).
	w0:  f32,
	/// The graph's zoom at press.
	z:   f32,
}

/// What the footer under the rows shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Foot {
	/// Nothing (no repository).
	None,
	/// Shimmering placeholder rows (first load).
	Skeleton,
	/// No commits yet.
	Empty {
		/// The working tree has changes to commit.
		dirty: bool,
	},
	/// Older history is loading.
	Loading,
	/// More history exists; a button pages it in.
	More,
	/// The first commit is loaded.
	End(usize),
}

impl Foot {
	/// The footer's height in the spacer.
	#[expect(clippy::cast_precision_loss, reason = "a small row count")]
	fn height(&self) -> f32 {
		match self {
			Self::None => 0.0,
			Self::Skeleton => SKELETON_ROWS as f32 * ROW_H,
			Self::Empty { .. } => EMPTY_H,
			Self::Loading | Self::More | Self::End(_) => FOOT_H,
		}
	}
}

/// A ref chip on a commit row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Chip {
	/// What it stands for.
	kind:    ChipKind,
	/// Short name.
	name:    String,
	/// Remotes carrying the branch at this commit.
	remotes: Vec<String>,
	/// The checked-out branch or detached `HEAD`.
	head:    bool,
}

/// The kind of a [`Chip`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChipKind {
	/// A local branch (maybe with remote-tracking twins).
	Local,
	/// Remote-tracking branches only.
	Remote,
	/// A tag.
	Tag,
	/// A linked worktree's `HEAD`.
	Worktree,
	/// A detached `HEAD`.
	Detached,
}

impl Chip {
	/// The chip for `label`.
	fn of(label: &RefLabel) -> Self {
		let kind = match label.kind {
			RefKind::Branch if label.local => ChipKind::Local,
			RefKind::Branch => ChipKind::Remote,
			RefKind::Tag => ChipKind::Tag,
			RefKind::Worktree => ChipKind::Worktree,
			RefKind::Head => ChipKind::Detached,
		};
		Self { kind, name: label.name.clone(), remotes: label.remotes.clone(), head: label.head }
	}

	/// Display order: `HEAD` first, then local branches, remote branches,
	/// tags and worktrees.
	const fn rank(&self) -> u8 {
		if self.head {
			return 0;
		}
		match self.kind {
			ChipKind::Detached => 0,
			ChipKind::Local => 1,
			ChipKind::Remote => 2,
			ChipKind::Tag => 3,
			ChipKind::Worktree => 4,
		}
	}

	/// The ref it names for checkout, menus and drags (`origin/x` for a
	/// remote-only branch).
	fn target(&self) -> String {
		match (self.kind, self.remotes.first()) {
			(ChipKind::Remote, Some(remote)) => format!("{remote}/{}", self.name),
			_ => self.name.clone(),
		}
	}

	/// Its icon.
	const fn icon(&self) -> Icon {
		match self.kind {
			ChipKind::Local if self.head => Icon::Check,
			ChipKind::Local => Icon::Branch,
			ChipKind::Remote => Icon::Globe,
			ChipKind::Tag => Icon::Tag,
			ChipKind::Worktree => Icon::Layers,
			ChipKind::Detached => Icon::Commit,
		}
	}

	/// Its CSS kind class.
	const fn class(&self) -> &'static str {
		match self.kind {
			ChipKind::Local => "br",
			ChipKind::Remote => "rm",
			ChipKind::Tag => "tg",
			ChipKind::Worktree => "wt",
			ChipKind::Detached => "hd",
		}
	}

	/// The tooltip.
	fn title(&self) -> String {
		let remotes = || {
			self
				.remotes
				.iter()
				.map(|r| format!("{r}/{}", self.name))
				.collect::<Vec<_>>()
				.join(", ")
		};
		match self.kind {
			ChipKind::Local if self.remotes.is_empty() => {
				format!("{} — double-click to check out", self.name)
			},
			ChipKind::Local => format!("{} · {} — double-click to check out", self.name, remotes()),
			ChipKind::Remote => format!("{} — double-click to check out", remotes()),
			ChipKind::Tag => format!("Tag {} — double-click to check out", self.name),
			ChipKind::Worktree => format!("Worktree {} — double-click to open", self.name),
			ChipKind::Detached => String::from("Detached HEAD"),
		}
	}

	/// Estimated rendered width (px) for fitting chips into the column.
	#[expect(clippy::cast_precision_loss, reason = "short names")]
	fn width(&self) -> f32 {
		let text = self.name.chars().count() as f32 * 6.0;
		let badge = match self.kind {
			ChipKind::Local if !self.remotes.is_empty() => {
				17.0 + if self.remotes.len() > 1 { 8.0 } else { 0.0 }
			},
			ChipKind::Remote if self.remotes.len() > 1 => 14.0,
			_ => 0.0,
		};
		26.0 + text + badge
	}
}

/// The chips of `refs` in display order.
fn chips(refs: &[RefLabel]) -> Vec<Chip> {
	let mut out: Vec<Chip> = refs.iter().map(Chip::of).collect();
	out.sort_by_key(Chip::rank);
	out
}

/// How many chips of `widths` show in `avail` px: all when they fit, else
/// as many as fit beside a `+N` chip of `more` px (at least one, which
/// then ellipsizes).
fn fit_chips(widths: &[f32], avail: f32, gap: f32, more: f32) -> usize {
	let total: f32 = widths.iter().sum::<f32>() + gap * px(widths.len().saturating_sub(1));
	if total <= avail {
		return widths.len();
	}
	let mut used = more;
	let mut n = 0;
	for w in widths {
		used += w + gap;
		if used > avail {
			break;
		}
		n += 1;
	}
	n.max(1).min(widths.len())
}

/// The item rows `[first, last)` to render for scroll offset `top` and a
/// view `height` px tall over `total` rows (with overscan).
#[expect(
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "non-negative row offsets"
)]
fn window(top: f32, height: f32, total: usize) -> Range<usize> {
	let first = (top.max(0.0) / ROW_H).floor() as usize;
	let last = ((top.max(0.0) + height.max(0.0)) / ROW_H).ceil() as usize;
	let start = first.saturating_sub(OVERSCAN).min(total);
	let end = last.saturating_add(OVERSCAN).min(total);
	start..end.max(start)
}

/// Where to scroll to bring the row at `y` into a view `height` px tall
/// scrolled to `top`: `None` when fully visible; far rows center and jump
/// (`false`), near ones slide just into view (`true`).
fn reveal_target(y: f32, top: f32, height: f32) -> Option<(f32, bool)> {
	if y >= top && y + ROW_H <= top + height {
		return None;
	}
	let far = y + ROW_H < top - height || y > top + 2.0 * height;
	if far || height < ROW_H * 3.0 {
		return Some(((y + ROW_H / 2.0 - height / 2.0).max(0.0), false));
	}
	let to = if y < top {
		y - ROW_H
	} else {
		y + 2.0 * ROW_H - height
	};
	Some((to.max(0.0), true))
}

/// `usize` → px.
#[expect(clippy::cast_precision_loss, reason = "row counts stay far below 2^24")]
const fn px(n: usize) -> f32 {
	n as f32
}

/// Git block `id`'s graph.
fn graph(stage: &Stage, id: u64) -> Option<&Graph> {
	stage.git(id).map(|v| &v.graph)
}

/// Git block `id`'s graph, mutably (borrowing only the stage, so the
/// document stays usable beside it).
fn graph_mut(stage: &mut Stage, id: u64) -> Option<&mut Graph> {
	stage.git_mut(id).map(|v| &mut v.graph)
}

/// Pooled row `s` of git block `id`'s graph.
fn slot(app: &Tern, id: u64, s: usize) -> Option<Slot> {
	graph(&app.stage, id).and_then(|g| g.slots.get(s).copied())
}

/// Pooled row `s` of git block `id`'s graph, mutably.
fn slot_mut(stage: &mut Stage, id: u64, s: usize) -> Option<&mut Slot> {
	graph_mut(stage, id).and_then(|g| g.slots.get_mut(s))
}

// ------------------------------------------------------------------- mount

/// Mounts git block `id`'s search bar, header, scroller and footer into
/// its graph region.
pub fn mount(app: &mut Tern, id: u64) {
	let Some(host) = super::view(app, id).map(|v| v.regions.graph) else {
		return;
	};
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="kg">
			<div class="kg-search">
				<i:search/>
				<input ref=input placeholder="Search commits by message, author or SHA" autocomplete="off" spellcheck="false"
					on:input={move |app: &mut Tern, ev| {
						let q = app.ui.input_value(ev.target).to_owned();
						super::with_repo(app, id, |repo, _| repo.set_search(&q));
						app.render();
					}}
					on:keydown={move |app: &mut Tern, ev| search_key(app, id, ev)}/>
				<span ref=count class="kg-count"/>
				<button class="icon-btn" title="Previous match  ⇧⏎" aria-label="Previous match"
					on:click={move |app: &mut Tern, _| step_search(app, id, -1)}><i:chev-up/></button>
				<button class="icon-btn" title="Next match  ⏎" aria-label="Next match"
					on:click={move |app: &mut Tern, _| step_search(app, id, 1)}><i:chev/></button>
				<button class="icon-btn" title="Close  esc" aria-label="Close search"
					on:click={move |app: &mut Tern, _| close_search(app, id)}><i:x/></button>
			</div>
			<div class="kg-head">
				<div ref=track class="kg-track">
					<div class="kg-h kg-refs"><span>"Branch / Tag"</span><span ref=g_refs class="kg-grip"/></div>
					<div class="kg-h kg-lanes"><span>"Graph"</span><span ref=g_lanes class="kg-grip"/></div>
					<div class="kg-h kg-msg"><span>"Commit message"</span><span ref=g_msg class="kg-grip"/></div>
					<div class="kg-h kg-author"><span>"Author"</span></div>
					<div class="kg-h kg-date"><span>"Date"</span></div>
					<div class="kg-h kg-sha"><span>"SHA"</span></div>
				</div>
			</div>
			<div ref=scroller class="kg-scroll" tabindex="0" role="grid" aria-label="Commit history"
				on:keydown={move |app: &mut Tern, ev| list_key(app, id, ev)}>
				<div ref=spacer class="kg-spacer">
					<div ref=foot class="kg-foot"/>
				</div>
			</div>
		</div>
	);
	for (grip, col) in [(r.g_refs, Col::Refs), (r.g_lanes, Col::Lanes), (r.g_msg, Col::Msg)] {
		ui.on(grip, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
			grip_down(app, id, ev, col);
		});
		ui.on(grip, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| {
			grip_move(app, id, ev);
		});
		ui.on(grip, EventKind::PointerUp, move |app: &mut Tern, ev: &mut Event| {
			grip_up(app, id, ev);
		});
		ui.on(grip, EventKind::DblClick, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			reset_col(app, col);
		});
	}
	ui.on(r.scroller, EventKind::Scroll, move |app: &mut Tern, _| on_scroll(app, id));
	let dark = app.theme == Theme::Dark;
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return;
	};
	g.root = r.root;
	g.input = r.input;
	g.count = r.count;
	g.track = r.track;
	g.scroller = r.scroller;
	g.spacer = r.spacer;
	g.foot = r.foot;
	g.dark.set(dark);
}

/// Mounts pooled row `index` of git block `id`'s graph with its handlers,
/// hidden (`off`) until it shows an item.
fn mount_slot(app: &mut Tern, id: u64, index: usize) -> Option<Slot> {
	let spacer = graph(&app.stage, id)?.spacer;
	let ui = &mut app.ui;
	let r = ui!(ui, spacer =>
		<div class="kg-row off">
			<div ref=refs class="kg-c kg-refs"/>
			<div ref=lanes class="kg-c kg-lanes"/>
			<div ref=msg class="kg-c kg-msg"/>
			<div ref=author class="kg-c kg-author"/>
			<div ref=date class="kg-c kg-date"/>
			<div ref=sha class="kg-c kg-sha"/>
		</div>
	);
	ui.on(r.root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		row_click(app, id, index, ev);
	});
	ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		if ev.button == PointerButton::Secondary
			|| (ev.button == PointerButton::Primary && ev.mods.ctrl)
		{
			row_menu(app, id, index, ev.x, ev.y);
			ev.prevent();
			ev.stop();
		} else if ev.button == PointerButton::Primary {
			row_press(app, id, index);
		}
	});
	ui.on(r.root, EventKind::ForceClick, move |app: &mut Tern, ev: &mut Event| {
		row_peek(app, id, index, ev);
	});
	Some(Slot {
		root:   r.root,
		refs:   r.refs,
		lanes:  r.lanes,
		msg:    r.msg,
		author: r.author,
		date:   r.date,
		sha:    r.sha,
		shown:  None,
		on:     false,
		state:  RowState::default(),
	})
}

// -------------------------------------------------------------------- sync

/// Syncs git block `id`'s graph with its repository.
pub fn sync(app: &mut Tern, id: u64) {
	sync_search(app, id);
	sync_cols(app, id);
	sync_model(app, id);
	reveal(app, id);
	refresh(app, id);
}

/// Refills git block `id`'s window when the viewport height changed
/// (window resize); cheap to call every frame.
pub fn tick(app: &mut Tern, id: u64) {
	let height = app.ui.viewport[1];
	if graph(&app.stage, id).is_some_and(|g| (height - g.viewport).abs() > 0.5 && g.model.is_some())
	{
		refresh(app, id);
	}
}

/// Repaints git block `id`'s lanes after a theme switch.
pub fn theme_changed(app: &mut Tern, id: u64) {
	let dark = app.theme == Theme::Dark;
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return;
	};
	g.dark.set(dark);
	for slot in &g.slots {
		app.ui.mark_paint(slot.lanes);
	}
}

/// Puts keyboard focus on git block `id`'s commit list (its rows' keys
/// are the window's git keys: J/K ↓/↑, Space; [`list_key`] the rest).
pub fn focus(app: &mut Tern, id: u64) {
	if let Some(scroller) = graph(&app.stage, id).map(|g| g.scroller) {
		stencil_kit::focus::focus(&mut app.ui, scroller);
	}
}

/// Keys on the focused commit list besides the window's git keys: Home /
/// End select the newest / oldest loaded commit, PgUp / PgDn move a page,
/// ⏎ moves focus into the inspector.
fn list_key(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.mods.meta
		|| ev.mods.ctrl
		|| ev.mods.alt
		|| Some(ev.target) != graph(&app.stage, id).map(|g| g.scroller)
	{
		return;
	}
	let Some(scroller) = graph(&app.stage, id).map(|g| g.scroller) else {
		return;
	};
	let page =
		((app.ui.rect(scroller).h / app.ui.current_zoom(scroller) / ROW_H) as isize - 1).max(1);
	let delta = match ev.key {
		Some(Key::Home) => -isize::MAX,
		Some(Key::End) => isize::MAX,
		Some(Key::PageUp) => -page,
		Some(Key::PageDown) => page,
		Some(Key::Enter) => {
			if super::inspector::focus(app, id) {
				ev.prevent();
				ev.stop();
			}
			return;
		},
		_ => return,
	};
	super::with_repo(app, id, |repo, _| repo.step(delta));
	app.render();
	ev.prevent();
	ev.stop();
}

/// Focuses git block `id`'s graph search field.
pub fn focus_search(app: &mut Tern, id: u64) {
	if let Some(input) = graph(&app.stage, id).map(|g| g.input) {
		stencil_kit::focus::focus(&mut app.ui, input);
	}
}

/// Shows git block `id`'s search bar while search is open; fills the field
/// when it opens and keeps the count current.
fn sync_search(app: &mut Tern, id: u64) {
	let search = super::repo(app, id).and_then(|r| r.search.as_ref());
	let open = search.is_some();
	let query = search.map(|s| s.query.clone()).unwrap_or_default();
	let count = match search {
		Some(s) if s.query.trim().is_empty() => String::new(),
		Some(s) if s.hits.is_empty() => String::from("No matches"),
		Some(s) => format!("{} of {}", s.cur + 1, s.hits.len()),
		None => String::new(),
	};
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return;
	};
	if open && !g.search {
		app.ui.set_input_value(g.input, &query);
	}
	g.search = open;
	app.ui.toggle_class(g.root, "searching", open);
	app.ui.toggle_class(g.count, "none", count == "No matches");
	app.ui.set_text(g.count, &count);
}

/// The column widths the settings and git block `id`'s lane count ask
/// for.
fn cols(app: &Tern, id: u64) -> Cols {
	let s = &app.session.settings.git;
	let lanes = super::repo(app, id).map_or(1, |r| r.snap.layout.width.max(1));
	Cols {
		refs:   s.ref_column_width.max(REFS_MIN),
		lanes:  s
			.graph_column_width
			.map_or_else(|| auto_lanes(lanes), |w| w.max(LANES_MIN)),
		msg:    s.message_column_width.max(MSG_MIN),
		author: s.show_commit_author,
		date:   s.show_commit_date,
		sha:    s.show_commit_sha,
	}
}

/// The lanes column width that fits `lanes` lanes.
fn auto_lanes(lanes: u16) -> f32 {
	(f32::from(lanes) * LANE_W + 2.0 * LANE_PAD).clamp(LANES_MIN, AUTO_LANES_MAX)
}

/// Applies git block `id`'s column widths and visibility as custom
/// properties and classes.
fn sync_cols(app: &mut Tern, id: u64) {
	let next = cols(app, id);
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return;
	};
	if g.cols == Some(next) {
		return;
	}
	let root = g.root;
	let ui = &mut app.ui;
	ui.style(root)
		.var("--kg-refs", Length::Px(next.refs))
		.var("--kg-lanes", Length::Px(next.lanes))
		.var("--kg-msg", Length::Px(next.msg))
		.var("--kg-min", Length::Px(next.total()));
	ui.toggle_class(root, "no-author", !next.author);
	ui.toggle_class(root, "no-date", !next.date);
	ui.toggle_class(root, "no-sha", !next.sha);
	let refilled = g.cols.is_some_and(|c| c.refs != next.refs);
	g.cols = Some(next);
	if refilled {
		// Chip overflow depends on the Branch/Tag width.
		g.epoch += 1;
	}
}

/// The working-tree rows of `snap` (main first, then linked worktrees).
fn wips(snap: &Snapshot, summary: &str) -> Vec<Wip> {
	let at = |oid: Option<&str>| -> (u16, u8, Option<usize>) {
		oid.and_then(|oid| snap.commits.iter().position(|c| c.id == oid))
			.and_then(|row| {
				snap
					.layout
					.rows
					.get(row)
					.map(|r| (r.lane, r.color, Some(row)))
			})
			.unwrap_or((0, 0, None))
	};
	let mut out = Vec::new();
	let working = &snap.working;
	if working.is_dirty() {
		let (lane, color, target) = at(snap.head.oid());
		let conflicted = |c: Option<Change>| c == Some(Change::Conflicted);
		out.push(Wip {
			linked: None,
			name: summary.trim().to_owned(),
			staged: working.staged().count(),
			unstaged: working.unstaged().count(),
			conflicts: working
				.files
				.iter()
				.filter(|f| conflicted(f.staged) || conflicted(f.unstaged))
				.count(),
			lane,
			color,
			target,
		});
	}
	for wt in snap.worktrees.iter().filter(|w| w.changes > 0) {
		let (lane, color, target) = at(wt.head.as_deref());
		out.push(Wip {
			linked: Some(wt.path.clone()),
			name: wt.name.clone(),
			staged: wt.changes,
			unstaged: 0,
			conflicts: 0,
			lane,
			color,
			target,
		});
	}
	out
}

/// Rebuilds git block `id`'s model when the snapshot or the working-tree
/// rows changed: spacer height and footer.
fn sync_model(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("graph_model", id).entered();
	let Some(repo) = super::repo(app, id) else {
		let dropped = graph_mut(&mut app.stage, id).is_some_and(|g| {
			let dropped = g.model.take().is_some();
			if dropped {
				g.epoch += 1;
			}
			dropped
		});
		if dropped {
			set_foot(app, id, Foot::None, 0);
			refresh(app, id);
		}
		return;
	};
	let snap = &repo.snap;
	let next_wips = wips(snap, &repo.composer.summary);
	let foot = if snap.commits.is_empty() {
		if repo.ready {
			Foot::Empty { dirty: snap.working.is_dirty() }
		} else {
			Foot::Skeleton
		}
	} else if repo.loading_more() {
		Foot::Loading
	} else if snap.has_more {
		Foot::More
	} else {
		Foot::End(snap.commits.len())
	};
	let items = next_wips.len() + snap.commits.len();
	let history = repo.history();
	set_foot(app, id, foot, items);
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return;
	};
	let placed = g.model.as_ref().is_some_and(|m| {
		m.history == history
			&& m.wips.len() == next_wips.len()
			&& m.wips.iter().zip(&next_wips).all(|(a, b)| a.placed_like(b))
	});
	if placed {
		if let Some(model) = &mut g.model
			&& model.wips != next_wips
		{
			model.wips = next_wips;
			g.labels += 1;
		}
		return;
	}
	g.model = Some(Model { history, wips: next_wips });
	g.epoch += 1;
}

/// Positions git block `id`'s footer after `items` rows, sizes the spacer
/// and rebuilds the footer when its kind changed.
fn set_foot(app: &mut Tern, id: u64, foot: Foot, items: usize) {
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return;
	};
	let (spacer, node) = (g.spacer, g.foot);
	let top = px(items) * ROW_H;
	let ui = &mut app.ui;
	ui.style(spacer).set(P::Height, top + foot.height());
	ui.style(node)
		.set(P::Top, top)
		.set(P::Height, foot.height());
	if g.foot_is.as_ref() == Some(&foot) {
		return;
	}
	ui.clear_children(node);
	for kind in ["skeleton", "empty", "paging"] {
		ui.remove_class(node, kind);
	}
	match &foot {
		Foot::None => {},
		Foot::Skeleton => {
			ui.add_class(node, "skeleton");
			for i in 0..SKELETON_ROWS {
				let refs = if i % 4 == 0 { (i * 37 % 50) + 44 } else { 0 };
				let widths = [refs, (i * 53 % 160) + 160, (i * 29 % 40) + 70];
				let dot = LANE_PAD + LANE_W / 2.0 - DOT_R;
				let r = ui!(ui, node =>
					<div class="kg-sk">
						<span class="sk-refs"><span class="sk-bar" style={InlineStyle::new().with(P::Width, px(widths[0]))}/></span>
						<span class="sk-lane"><span class="sk-dot" style={InlineStyle::new().with(P::Left, dot)}/></span>
						<span class="sk-msg"><span class="sk-bar" style={InlineStyle::new().with(P::Width, px(widths[1]))}/></span>
						<span class="sk-bar sk-end" style={InlineStyle::new().with(P::Width, px(widths[2]))}/>
					</div>
				);
				ui.style(r.root)
					.set(P::AnimationDelay, Duration::from_millis(i as u64 * 70));
			}
		},
		Foot::Empty { dirty } => {
			ui.add_class(node, "empty");
			let r = ui!(ui, node =>
				<div class="kg-empty">
					<div class="kg-empty-mark"><i:commit/></div>
					<div class="kg-empty-t">"No commits yet"</div>
					<div class="kg-empty-s">"Stage files and write a message to make the first commit."</div>
					<button ref=go class="btn sm accent"
						on:click={move |app: &mut Tern, _| select_wip(app, id)}><i:diff/>"Review changes"</button>
				</div>
			);
			if !dirty {
				ui.set_attr(r.go, "disabled", true);
				ui.set_attr(r.go, "title", "The working tree is clean");
			}
		},
		Foot::Loading => {
			ui.add_class(node, "paging");
			ui!(ui, node => <div class="kg-note"><span class="kg-spin"/>"Loading older commits…"</div>);
		},
		Foot::More => {
			ui.add_class(node, "paging");
			ui!(ui, node =>
				<button class="btn sm kg-more" on:click={move |app: &mut Tern, _| {
					super::with_repo(app, id, |repo, _| repo.load_more());
					app.render();
				}}><i:download/>"Load more commits"</button>
			);
		},
		Foot::End(n) => {
			ui.add_class(node, "paging");
			let label = format!("Beginning of history · {}", fmt::count(*n, "commit", "commits"));
			ui!(ui, node => <div class="kg-note end"><span class="kg-end-dot"/>{label}</div>);
		},
	}
	g.foot_is = Some(foot);
}

/// Scrolls a row the repository asked to reveal into git block `id`'s
/// view (the first block on the repository to sync takes the request).
fn reveal(app: &mut Tern, id: u64) {
	let Some(row) = super::repo_mut(app, id).and_then(|r| r.reveal.take()) else {
		return;
	};
	let Some(g) = graph(&app.stage, id) else {
		return;
	};
	let wips = g.model.as_ref().map_or(0, |m| m.wips.len());
	let scroller = g.scroller;
	let z = app.ui.current_zoom(scroller);
	let height = app.ui.rect(scroller).h / z;
	let [left, top] = app.ui.node(scroller).scroll;
	if let Some((to, smooth)) = reveal_target(px(wips + row) * ROW_H, top / z, height) {
		let behavior = if smooth {
			ScrollBehavior::Smooth
		} else {
			ScrollBehavior::Instant
		};
		app.ui.scroll_to(scroller, left, to * z, behavior);
	}
}

/// Follows a scroll of git block `id`'s history: refills the window,
/// slides the header, pages in older history near the end.
fn on_scroll(app: &mut Tern, id: u64) {
	let Some(g) = graph(&app.stage, id) else {
		return;
	};
	let (scroller, track, root) = (g.scroller, g.track, g.root);
	let wips = g.model.as_ref().map_or(0, |m| m.wips.len());
	let [left, top] = app.ui.node(scroller).scroll;
	let z = app.ui.current_zoom(scroller);
	app.ui
		.style(track)
		.set(P::Transform, TransformFn::translate_x(-left / z));
	app.ui.toggle_class(root, "scrolled", top > 1.0);
	refresh(app, id);
	let Some(repo) = super::repo(app, id) else {
		return;
	};
	let total = wips + repo.snap.commits.len();
	let end = window(top / z, app.ui.viewport[1] / z, total).end;
	let near = end + PAGE_AHEAD >= total;
	if near
		&& app.session.settings.git.lazy_load_commits
		&& repo.snap.has_more
		&& !repo.loading_more()
	{
		super::with_repo(app, id, |repo, _| repo.load_more());
		app.render();
	}
}

/// Fills git block `id`'s pooled rows for the visible window and updates
/// their state classes.
fn refresh(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("graph_refresh", id).entered();
	let Some(snap) = super::repo(app, id).map(|r| Rc::clone(&r.snap)) else {
		let Some(g) = graph_mut(&mut app.stage, id) else {
			return;
		};
		for slot in &mut g.slots {
			if slot.on {
				app.ui.toggle_class(slot.root, "off", true);
				slot.on = false;
			}
		}
		return;
	};
	let height = app.ui.viewport[1];
	let Some(scroller) = graph(&app.stage, id).map(|g| g.scroller) else {
		return;
	};
	// Rows are `ROW_H` px at the graph's zoom; offsets and the viewport are
	// window px.
	let z = app.ui.current_zoom(scroller);
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return;
	};
	let wips = g.model.as_ref().map(|m| m.wips.clone()).unwrap_or_default();
	let total = wips.len() + snap.commits.len();
	g.viewport = height;
	let (epoch, labels) = (g.epoch, g.labels);
	let top = app.ui.node(g.scroller).scroll[1] / z;
	let range = window(top, height / z, total);
	let want = window(0.0, height / z, usize::MAX).len() + 2;
	let mut pool = g.slots.len();
	while pool < want {
		let Some(slot) = mount_slot(app, id, pool) else {
			return;
		};
		if let Some(g) = graph_mut(&mut app.stage, id) {
			g.slots.push(slot);
		}
		pool += 1;
	}
	let mut used = vec![false; pool];
	for item in range {
		let s = item % pool;
		used[s] = true;
		let Some(current) = slot(app, id, s) else {
			return;
		};
		let key = (epoch, if item < wips.len() { labels } else { 0 }, item);
		if current.shown != Some(key) {
			fill(app, id, s, item, &snap, &wips);
			if let Some(slot) = slot_mut(&mut app.stage, id, s) {
				slot.shown = Some(key);
			}
		}
		if !current.on {
			app.ui.toggle_class(current.root, "off", false);
			if let Some(slot) = slot_mut(&mut app.stage, id, s) {
				slot.on = true;
			}
		}
	}
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return;
	};
	for (slot, used) in g.slots.iter_mut().zip(used) {
		if !used && slot.on {
			app.ui.toggle_class(slot.root, "off", true);
			slot.on = false;
		}
	}
	sync_states(app, id, &snap, wips.len());
}

/// Toggles `.sel`, `.hit` and `.cur` on git block `id`'s displayed rows.
fn sync_states(app: &mut Tern, id: u64, snap: &Snapshot, wips: usize) {
	let Tern { ui, session, stage, .. } = app;
	let Some(view) = stage.git_mut(id) else {
		return;
	};
	let Some(repo) = session.repos.get(&view.root) else {
		return;
	};
	let g = &mut view.graph;
	let (ids, wip): (FxHashSet<&str>, bool) = match &repo.sel {
		Selection::Commits { ids, .. } => (ids.iter().map(String::as_str).collect(), false),
		Selection::Wip => (FxHashSet::default(), true),
		Selection::None => (FxHashSet::default(), false),
	};
	let (hits, cur): (&[usize], Option<usize>) = repo
		.search
		.as_ref()
		.map_or((&[], None), |s| (s.hits.as_slice(), s.hits.get(s.cur).copied()));
	for slot in &mut g.slots {
		let Some((_, _, item)) = slot.shown.filter(|_| slot.on) else {
			continue;
		};
		let state = if item < wips {
			let main = g
				.model
				.as_ref()
				.is_some_and(|m| m.wips.get(item).is_some_and(|w| w.linked.is_none()));
			RowState { sel: wip && main, hit: false, cur: false }
		} else {
			let row = item - wips;
			let id = snap.commits.get(row).map_or("", |c| c.id.as_str());
			RowState {
				sel: ids.contains(id),
				hit: hits.binary_search(&row).is_ok(),
				cur: cur == Some(row),
			}
		};
		if state != slot.state {
			ui.toggle_class(slot.root, "sel", state.sel);
			ui.toggle_class(slot.root, "hit", state.hit);
			ui.toggle_class(slot.root, "cur", state.cur);
			slot.state = state;
		}
	}
}

// -------------------------------------------------------------------- rows

/// Fills pooled row `s` of git block `id` with item `item` (a working-tree
/// row or a commit).
fn fill(app: &mut Tern, id: u64, s: usize, item: usize, snap: &Snapshot, wips: &[Wip]) {
	let Some(slot) = slot(app, id, s) else {
		return;
	};
	let ui = &mut app.ui;
	ui.style(slot.root).set(P::Top, px(item) * ROW_H);
	for cell in [slot.refs, slot.lanes, slot.msg, slot.author] {
		ui.clear_children(cell);
	}
	ui.set_text(slot.date, "");
	ui.set_text(slot.sha, "");
	ui.remove_attr(slot.date, "title");
	ui.remove_attr(slot.root, "title");
	let links = links(wips, item);
	if let Some(wip) = wips.get(item) {
		fill_wip(app, id, slot, wip, links);
	} else if let Some(commit) = snap.commits.get(item - wips.len()) {
		fill_commit(app, id, slot, snap, item - wips.len(), commit, links);
	}
}

/// The dashed working-tree connectors crossing item row `item`.
fn links(wips: &[Wip], item: usize) -> Vec<Dashed> {
	let mut out = Vec::new();
	for (w, wip) in wips.iter().enumerate() {
		let Some(target) = wip.target.map(|t| t + wips.len()) else {
			continue;
		};
		let span = match item {
			i if i == w => Some((Y::Mid, Y::Bottom)),
			i if i > w && i < target => Some((Y::Top, Y::Bottom)),
			i if i == target => Some((Y::Top, Y::Mid)),
			_ => None,
		};
		if let Some((from, to)) = span {
			out.push(Dashed { lane: wip.lane, color: wip.color, from, to });
		}
	}
	out
}

/// Fills a working-tree row of git block `id`.
fn fill_wip(app: &mut Tern, id: u64, slot: Slot, wip: &Wip, links: Vec<Dashed>) {
	let ui = &mut app.ui;
	ui.toggle_class(slot.root, "wip", true);
	ui.toggle_class(slot.root, "local", false);
	let paint = RowPaint {
		segments: Vec::new(),
		node:     Some(Node {
			lane:  wip.lane,
			color: wip.color,
			kind:  NodeKind::Wip,
			head:  false,
			local: false,
		}),
		dashed:   links,
		refs:     false,
	};
	set_painter(app, id, slot.lanes, paint);
	let ui = &mut app.ui;
	match &wip.linked {
		None => {
			let label = if wip.name.is_empty() {
				String::from("Working tree")
			} else {
				wip.name.clone()
			};
			ui!(ui, slot.msg => <span class="kg-wip-ic"><i:pen/></span>);
			ui!(ui, slot.msg => <span class="kg-subj">{label}</span>);
			let counts = ui!(ui, slot.msg => <span class="kg-counts"/>).root;
			if wip.conflicts > 0 {
				ui!(ui, counts => <span class="cnt cf">{fmt::count(wip.conflicts, "conflict", "conflicts")}</span>);
			}
			if wip.staged > 0 {
				ui!(ui, counts => <span class="cnt st">{format!("{} staged", wip.staged)}</span>);
			}
			if wip.unstaged > 0 {
				ui!(ui, counts => <span class="cnt un">{format!("{} unstaged", wip.unstaged)}</span>);
			}
			ui.set_attr(slot.root, "title", "Working tree — click to review and commit");
		},
		Some(path) => {
			let chip = Chip {
				kind:    ChipKind::Worktree,
				name:    wip.name.clone(),
				remotes: Vec::new(),
				head:    false,
			};
			let wrap = ui!(ui, slot.refs => <div class="kg-chips"/>).root;
			mount_chip_el(app, wrap, &chip, wip.color);
			let ui = &mut app.ui;
			ui!(ui, slot.msg => <span class="kg-wip-ic wt"><i:layers/></span>);
			ui!(ui, slot.msg => <span class="kg-subj">{format!("Uncommitted changes in {}", wip.name)}</span>);
			ui!(ui, slot.msg =>
				<span class="kg-counts"><span class="cnt wt">{fmt::count(wip.staged, "change", "changes")}</span></span>
			);
			ui.set_attr(
				slot.root,
				"title",
				format!("{} — click to open this worktree", path.display()),
			);
		},
	}
}

/// Fills a commit row of git block `id`.
fn fill_commit(
	app: &mut Tern,
	id: u64,
	slot: Slot,
	snap: &Snapshot,
	row: usize,
	commit: &Commit,
	links: Vec<Dashed>,
) {
	let layout = snap.layout.rows.get(row);
	let (lane, color) = layout.map_or((0, 0), |l| (l.lane, l.color));
	let head = snap.head.oid() == Some(commit.id.as_str());
	let avatar = layout.is_some_and(|l| l.avatar);
	let kind = if avatar {
		NodeKind::Avatar
	} else if layout.is_some_and(|l| l.merge) {
		NodeKind::Merge
	} else {
		NodeKind::Dot
	};
	let ui = &mut app.ui;
	ui.toggle_class(slot.root, "wip", false);
	ui.toggle_class(slot.root, "local", commit.local);
	// Refs.
	let chips = chips(&commit.refs);
	if !chips.is_empty() {
		mount_chips(app, id, slot.refs, &chips, color, &commit.id);
	}
	// Lanes.
	let paint = RowPaint {
		segments: layout.map(|l| l.segments.clone()).unwrap_or_default(),
		node:     Some(Node { lane, color, kind, head, local: commit.local }),
		dashed:   links,
		refs:     !chips.is_empty(),
	};
	set_painter(app, id, slot.lanes, paint);
	if avatar {
		let av =
			avatar::mount(app, slot.lanes, &commit.author, &commit.email, &format!("kg-av l{color}"));
		let x = lane_x(lane) - AVATAR_R;
		app.ui.style(av).set(P::Left, x);
		app.ui.toggle_class(av, "head", head);
	}
	// Message (after the lane bar closing the band), author, date, SHA.
	let ui = &mut app.ui;
	ui!(ui, slot.msg => <span class="kg-bar" class={&format!("l{color}")}/>);
	ui!(ui, slot.msg => <span class="kg-subj">{commit.subject.clone()}</span>);
	if !commit.summary.is_empty() {
		ui!(ui, slot.msg => <span class="kg-sum">{commit.summary.clone()}</span>);
	}
	if app.session.settings.git.show_commit_author {
		avatar::mount(app, slot.author, &commit.author, &commit.email, "sm");
		let ui = &mut app.ui;
		ui!(ui, slot.author => <span class="nm">{commit.author.clone()}</span>);
	}
	let ui = &mut app.ui;
	ui.set_text(slot.date, &fmt::short_date(commit.time, fmt::now()));
	ui.set_attr(slot.date, "title", fmt::date(commit.time));
	ui.set_text(slot.sha, short(&commit.id));
	if commit.local {
		ui.set_attr(slot.root, "title", "Not pushed to any remote");
	}
}

/// Mounts `chips` of commit `commit` into the Branch/Tag cell `cell` of git
/// block `id`, collapsing what does not fit into a `+N` chip.
fn mount_chips(app: &mut Tern, id: u64, cell: NodeId, chips: &[Chip], color: u8, commit: &str) {
	let refs = graph(&app.stage, id)
		.and_then(|g| g.cols)
		.map_or(REFS_DEFAULT, |c| c.refs);
	let avail = refs - REFS_PAD;
	let widths: Vec<f32> = chips.iter().map(Chip::width).collect();
	let shown = fit_chips(&widths, avail, CHIP_GAP, MORE_W);
	let ui = &mut app.ui;
	let wrap = ui!(ui, cell => <div class="kg-chips"/>).root;
	for chip in &chips[..shown] {
		let el = mount_chip_el(app, wrap, chip, color);
		wire_chip(app, id, el, chip, commit);
	}
	let hidden = chips[shown..].to_vec();
	let ui = &mut app.ui;
	if !hidden.is_empty() {
		let title = hidden
			.iter()
			.map(Chip::target)
			.collect::<Vec<_>>()
			.join(", ");
		let more = ui!(ui, wrap => <span class="kg-chip more" title={title}>{format!("+{}", hidden.len())}</span>).root;
		let commit = commit.to_owned();
		ui.on(more, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			more_menu(app, id, ev.current, &hidden, &commit);
		});
	}
	// The faint line from the chips to the node (continued by the painter).
	let link = ui!(ui, cell => <span class="kg-link"/>).root;
	ui.add_class(link, &format!("l{color}"));
}

/// Creates one chip element (icon, name, remote badge) under `parent`.
fn mount_chip_el(app: &mut Tern, parent: NodeId, chip: &Chip, color: u8) -> NodeId {
	let ui = &mut app.ui;
	let r = ui!(ui, parent =>
		<span ref=el class="kg-chip" title={chip.title()}>
			{chip.icon()}
			<span class="nm">{chip.name.clone()}</span>
		</span>
	);
	ui.add_class(r.el, chip.class());
	ui.add_class(r.el, &format!("l{color}"));
	ui.toggle_class(r.el, "head", chip.head);
	let badge = match chip.kind {
		ChipKind::Local if !chip.remotes.is_empty() => true,
		ChipKind::Remote => chip.remotes.len() > 1,
		_ => false,
	};
	if badge {
		let rb = ui!(ui, r.el => <span class="rb"><i:globe/></span>).root;
		if chip.remotes.len() > 1 {
			ui!(ui, rb => <span class="n">{chip.remotes.len().to_string()}</span>);
		}
		if chip.kind == ChipKind::Remote {
			ui.add_class(rb, "count-only");
		}
	}
	r.el
}

/// Click (jump), double-click (checkout / open), right-click (menu) and
/// drag for a chip on commit `commit` in git block `id`.
fn wire_chip(app: &mut Tern, id: u64, el: NodeId, chip: &Chip, commit: &str) {
	if let Some(origin) = Origin::block(app, id) {
		match chip.kind {
			ChipKind::Local | ChipKind::Remote => {
				refdrag::attach(app, &origin, el, &RefTarget { name: chip.target(), tag: false });
			},
			ChipKind::Tag => {
				refdrag::attach(app, &origin, el, &RefTarget { name: chip.name.clone(), tag: true });
			},
			ChipKind::Worktree | ChipKind::Detached => {},
		}
	}
	let ui = &mut app.ui;
	let target = commit.to_owned();
	ui.on(el, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		if refdrag::swallow_click(app) {
			return;
		}
		super::with_repo(app, id, |repo, _| {
			repo.close_file();
			repo.jump(&target);
		});
		app.render();
	});
	let c = chip.clone();
	ui.on(el, EventKind::DblClick, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		chip_open(app, id, &c);
	});
	let c = chip.clone();
	ui.on(el, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		if ev.button == PointerButton::Secondary
			|| (ev.button == PointerButton::Primary && ev.mods.ctrl)
		{
			ev.prevent();
			ev.stop();
			chip_menu(app, id, &c, ev.x, ev.y);
		}
	});
}

/// Double-click on a chip in git block `id`: checks the ref out (tags
/// detached) or opens the worktree.
fn chip_open(app: &mut Tern, id: u64, chip: &Chip) {
	let op = match chip.kind {
		ChipKind::Local if chip.head => return,
		ChipKind::Local | ChipKind::Remote => Op::Checkout(chip.target()),
		ChipKind::Tag => Op::CheckoutDetached(chip.name.clone()),
		ChipKind::Worktree => {
			if let Some(path) = worktree_path(app, id, &chip.name) {
				open_worktree(app, id, &path);
			}
			return;
		},
		ChipKind::Detached => return,
	};
	if let Some(origin) = Origin::block(app, id) {
		super::run(app, &origin, op);
	}
	app.render();
}

/// The root of linked worktree `name` of git block `id`'s repository.
fn worktree_path(app: &Tern, id: u64, name: &str) -> Option<PathBuf> {
	super::repo(app, id).and_then(|r| {
		r.snap
			.worktrees
			.iter()
			.find(|w| w.name == name)
			.map(|w| w.path.clone())
	})
}

/// Takes git block `id` to the linked worktree at `path`, in place (its
/// toolbar's Back returns).
fn open_worktree(app: &mut Tern, id: u64, path: &Path) {
	let to = stencil_git::repos::Place::new(crate::session::hosts::host_of(id), path.to_path_buf());
	super::navigate(app, id, &to);
}

/// Right-click on a chip in git block `id`: the ref's menu.
fn chip_menu(app: &mut Tern, id: u64, chip: &Chip, x: f32, y: f32) {
	let Some(origin) = Origin::block(app, id) else {
		return;
	};
	match chip.kind {
		ChipKind::Local => menus::branch(app, &origin, &chip.name, None, x, y),
		ChipKind::Remote => {
			let remote = chip.remotes.first().cloned().unwrap_or_default();
			menus::branch(app, &origin, &chip.name, Some(&remote), x, y);
		},
		ChipKind::Tag => menus::tag(app, &origin, &chip.name, x, y),
		ChipKind::Worktree => {
			let Some(path) = worktree_path(app, id, &chip.name) else {
				return;
			};
			let open = path.clone();
			let items = vec![
				MenuItem::new("Open worktree")
					.lead(Icon::Open)
					.on_click(move |app: &mut Tern| open_worktree(app, id, &open)),
				MenuItem::new("Copy path")
					.lead(Icon::Copy)
					.on_click(move |app: &mut Tern| {
						menus::copy(app, &path.display().to_string());
					}),
			];
			menus::open_at(app, x, y, items);
		},
		ChipKind::Detached => {},
	}
}

/// The `+N` chip's menu in git block `id`: every hidden ref, each opening
/// its own menu, then commit `commit`'s actions.
fn more_menu(app: &mut Tern, id: u64, anchor: NodeId, hidden: &[Chip], commit: &str) {
	let r = app.ui.rect(anchor);
	let (x, y) = (r.x, r.y + r.h + 6.0);
	let mut items: Vec<MenuItem<Tern>> = hidden
		.iter()
		.map(|chip| {
			let c = chip.clone();
			MenuItem::new(chip.target())
				.lead(chip.icon())
				.on_click(move |app: &mut Tern| {
					chip_menu(app, id, &c, x, y);
				})
		})
		.collect();
	items.push(MenuItem::separator());
	let commit = commit.to_owned();
	items.push(
		MenuItem::new("Commit actions…")
			.lead(Icon::Commit)
			.on_click(move |app: &mut Tern| {
				if let Some(origin) = Origin::block(app, id) {
					menus::commit(app, &origin, &commit, x, y);
				}
			}),
	);
	menus::open_at(app, x, y, items);
}

/// Selects git block `id`'s working tree and shows it in the Files pane's
/// Changes tab.
fn select_wip(app: &mut Tern, id: u64) {
	super::with_repo(app, id, |repo, _| repo.select_wip());
	if let Some(origin) = Origin::block(app, id) {
		super::changes::show(app, &origin);
	}
	app.render();
}

/// The item pooled row `slot` of git block `id` shows.
fn shown_item(app: &Tern, id: u64, slot: usize) -> Option<usize> {
	self::slot(app, id, slot)?.shown.map(|(_, _, item)| item)
}

/// A click on pooled row `slot` of git block `id`: selects its commit
/// (Shift extends, ⌘ toggles) or the working tree / opens a linked
/// worktree.
fn row_click(app: &mut Tern, id: u64, slot: usize, ev: &Event) {
	if refdrag::swallow_click(app) {
		return;
	}
	let Some(item) = shown_item(app, id, slot) else {
		return;
	};
	match target(app, id, item) {
		Some(Target::Commit(commit)) => {
			let (extend, toggle) = (ev.mods.shift, ev.mods.meta);
			super::with_repo(app, id, |repo, _| repo.select_commit(&commit, extend, toggle));
			app.render();
		},
		Some(Target::Wip(None)) => select_wip(app, id),
		Some(Target::Wip(Some(path))) => open_worktree(app, id, &path),
		None => {},
	}
}

/// A primary press on pooled row `slot` of git block `id`: the main
/// working tree selects on press, like a native list row, so the refill a
/// status refresh brings (its counts change while files are edited, and
/// every time the window regains focus) cannot take the release's click
/// away. Commit rows select on click (Shift / ⌘ extend there).
fn row_press(app: &mut Tern, id: u64, slot: usize) {
	let Some(item) = shown_item(app, id, slot) else {
		return;
	};
	if matches!(target(app, id, item), Some(Target::Wip(None))) {
		select_wip(app, id);
	}
}

/// Right-click on pooled row `slot` of git block `id`: selects an
/// unselected commit and opens its menu.
fn row_menu(app: &mut Tern, id: u64, slot: usize, x: f32, y: f32) {
	let Some(item) = shown_item(app, id, slot) else {
		return;
	};
	match target(app, id, item) {
		Some(Target::Commit(commit)) => {
			let selected = super::repo(app, id).is_some_and(|r| r.sel.contains(&commit));
			if !selected {
				super::with_repo(app, id, |repo, _| repo.select_commit(&commit, false, false));
				app.render();
			}
			if let Some(origin) = Origin::block(app, id) {
				menus::commit(app, &origin, &commit, x, y);
			}
		},
		Some(Target::Wip(None)) => select_wip(app, id),
		Some(Target::Wip(Some(_))) | None => {},
	}
}

/// Force click on pooled row `slot` of git block `id` (or a ref chip on
/// it): peeks at its commit; the release then does not click.
fn row_peek(app: &mut Tern, id: u64, slot: usize, ev: &mut Event) {
	let Some(s) = self::slot(app, id, slot) else {
		return;
	};
	let Some((_, _, item)) = s.shown else {
		return;
	};
	if let Some(Target::Commit(commit)) = target(app, id, item)
		&& super::peek::open(app, id, &commit, s.root, ev.x)
	{
		ev.prevent();
		ev.stop();
	}
}

/// The displayed row of commit `commit` in git block `id`'s graph, if it is
/// in the window.
pub fn row_of(app: &Tern, id: u64, commit: &str) -> Option<NodeId> {
	graph(&app.stage, id)?
		.slots
		.iter()
		.filter(|s| s.on)
		.find_map(|s| {
			let (_, _, item) = s.shown?;
			matches!(target(app, id, item), Some(Target::Commit(c)) if c == commit).then_some(s.root)
		})
}

/// What an item row stands for.
enum Target {
	/// A commit id.
	Commit(String),
	/// A working tree (`Some` root for a linked one).
	Wip(Option<PathBuf>),
}

/// What item row `item` of git block `id` stands for.
fn target(app: &Tern, id: u64, item: usize) -> Option<Target> {
	let model = graph(&app.stage, id)?.model.as_ref()?;
	if let Some(wip) = model.wips.get(item) {
		return Some(Target::Wip(wip.linked.clone()));
	}
	super::repo(app, id)?
		.snap
		.commits
		.get(item - model.wips.len())
		.map(|c| Target::Commit(c.id.clone()))
}

// ------------------------------------------------------------------ search

/// Keys in git block `id`'s search field: Enter / ↓ next, ⇧Enter / ↑
/// previous, Esc closes.
fn search_key(app: &mut Tern, id: u64, ev: &mut Event) {
	let delta = match (&ev.key, ev.mods.shift) {
		(Some(Key::Enter), false) | (Some(Key::Down), _) => 1,
		(Some(Key::Enter), true) | (Some(Key::Up), _) => -1,
		(Some(Key::Escape), _) => {
			close_search(app, id);
			ev.stop();
			ev.prevent();
			return;
		},
		_ => return,
	};
	ev.stop();
	ev.prevent();
	step_search(app, id, delta);
}

/// Moves to the next or previous hit in git block `id`'s repository.
fn step_search(app: &mut Tern, id: u64, delta: isize) {
	super::with_repo(app, id, |repo, _| repo.search_step(delta));
	app.render();
}

/// Closes git block `id`'s search; focus in its bar goes to the commit
/// list.
fn close_search(app: &mut Tern, id: u64) {
	super::with_repo(app, id, |repo, _| repo.close_search());
	let in_bar = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.closest(f, ".kg-search").is_some());
	app.render();
	if in_bar {
		focus(app, id);
	}
}

// ----------------------------------------------------------------- columns

/// Starts dragging a column grip of git block `id`.
fn grip_down(app: &mut Tern, id: u64, ev: &mut Event, col: Col) {
	if ev.button != PointerButton::Primary {
		return;
	}
	// The rendered width: the message may be narrower than its setting.
	let Some(cell) = app.ui.closest(ev.current, ".kg-h") else {
		return;
	};
	// Widths are px at the graph's zoom; the pointer moves in window px.
	let z = app.ui.current_zoom(cell);
	let w0 = (app.ui.rect(cell).w / z).round();
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return;
	};
	g.resize = Some(Resize { col, x0: ev.x, w0, z });
	app.ui.set_pointer_capture(ev.current);
	app.ui.add_class(ev.current, "dragging");
	app.ui.add_class(g.root, "resizing");
	ev.prevent();
	ev.stop();
}

/// Resizes the column under git block `id`'s held grip.
fn grip_move(app: &mut Tern, id: u64, ev: &Event) {
	let Some(r) = graph(&app.stage, id).and_then(|g| g.resize) else {
		return;
	};
	let w = (r.w0 + (ev.x - r.x0) / r.z).round();
	let s = &mut app.session.settings.git;
	match r.col {
		Col::Refs => s.ref_column_width = w.max(REFS_MIN),
		Col::Lanes => s.graph_column_width = Some(w.max(LANES_MIN)),
		Col::Msg => s.message_column_width = w.max(MSG_MIN),
	}
	sync_cols(app, id);
	refresh(app, id);
}

/// Ends git block `id`'s grip drag and persists the widths (every graph
/// takes them at the render).
fn grip_up(app: &mut Tern, id: u64, ev: &Event) {
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return;
	};
	if g.resize.take().is_none() {
		return;
	}
	app.ui.remove_class(ev.current, "dragging");
	app.ui.remove_class(g.root, "resizing");
	app.session.save_settings();
	app.render();
}

/// Double-click on a grip: back to the default width (lanes: fit), in
/// every graph.
fn reset_col(app: &mut Tern, col: Col) {
	let s = &mut app.session.settings.git;
	match col {
		Col::Refs => s.ref_column_width = REFS_DEFAULT,
		Col::Lanes => s.graph_column_width = None,
		Col::Msg => s.message_column_width = MSG_DEFAULT,
	}
	app.session.save_settings();
	app.render();
}

// ------------------------------------------------------------------ lanes

/// What one row's lane painter draws.
#[derive(Clone, Debug, Default, PartialEq)]
struct RowPaint {
	/// Lane segments from the layout.
	segments: Vec<Segment>,
	/// The row's node.
	node:     Option<Node>,
	/// Working-tree connectors crossing the row.
	dashed:   Vec<Dashed>,
	/// The row has ref chips (a faint connector runs to the node).
	refs:     bool,
}

/// A row's node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Node {
	/// Its lane.
	lane:  u16,
	/// Its color index.
	color: u8,
	/// How it draws.
	kind:  NodeKind,
	/// The checked-out commit (accent halo).
	head:  bool,
	/// Unpushed (dashed ring).
	local: bool,
}

/// How a node draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NodeKind {
	/// A filled dot.
	Dot,
	/// A hollow ring (merge commits).
	Merge,
	/// Under the author's avatar (a DOM disc).
	Avatar,
	/// A dashed hollow ring (working tree).
	Wip,
}

impl NodeKind {
	/// How far lines stop short of the node center.
	const fn clearance(self) -> f32 {
		match self {
			Self::Dot => 0.0,
			Self::Merge => DOT_R,
			Self::Avatar => AVATAR_R,
			Self::Wip => WIP_R,
		}
	}

	/// The node's outer radius as drawn (an avatar's includes its ring).
	const fn rim(self) -> f32 {
		match self {
			Self::Dot | Self::Merge => DOT_R,
			Self::Avatar => AVATAR_R + AVATAR_RING,
			Self::Wip => WIP_R,
		}
	}
}

/// A dashed working-tree connector within one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Dashed {
	/// Its lane.
	lane:  u16,
	/// Its color index.
	color: u8,
	/// Start height.
	from:  Y,
	/// End height.
	to:    Y,
}

/// The x of `lane`'s center within the lanes cell.
fn lane_x(lane: u16) -> f32 {
	LANE_PAD + LANE_W * f32::from(lane) + LANE_W / 2.0
}

/// Installs a lane painter drawing `paint` on `cell` of git block `id`'s
/// graph.
fn set_painter(app: &mut Tern, id: u64, cell: NodeId, paint: RowPaint) {
	let Some(dark) = graph(&app.stage, id).map(|g| Rc::clone(&g.dark)) else {
		return;
	};
	app.ui.set_painter(
		cell,
		Some(Rc::new(move |cx: &mut PaintCx<'_>| paint_row(cx, &paint, dark.get()))),
	);
}

/// The y of height `y` in a row band starting at `top`, at zoom `z` (edges
/// overlap the neighbors by half a pixel so bands join without seams).
fn band_y(y: Y, top: f32, z: f32) -> f32 {
	match y {
		Y::Top => top - 0.5,
		Y::Mid => top + ROW_H * z / 2.0,
		Y::Bottom => top + ROW_H * z + 0.5,
	}
}

/// Points from `node`, a point at the node's height, to `lane`, a point on
/// another lane's vertical: a straight line when they share a lane or a
/// height, else an elbow: horizontal from `node`, then a quarter circle of
/// radius up to `r` into `lane`'s vertical.
fn elbow(node: [f32; 2], lane: [f32; 2], r: f32) -> Vec<[f32; 2]> {
	let (dx, dy) = (lane[0] - node[0], lane[1] - node[1]);
	if dx.abs() < 0.01 || dy.abs() < 0.01 {
		return vec![node, lane];
	}
	let r = r.min(dx.abs()).min(dy.abs());
	let (sx, sy) = (dx.signum(), dy.signum());
	// The corner's center: `r` short of the lane, `r` past the node's height.
	let c = [lane[0] - sx * r, node[1] + sy * r];
	let steps: u8 = 12;
	let mut points = Vec::with_capacity(usize::from(steps) + 3);
	points.push(node);
	points.extend((0..=steps).map(|i| {
		let a = std::f32::consts::FRAC_PI_2 * f32::from(i) / f32::from(steps);
		[c[0] + sx * r * a.sin(), c[1] - sy * r * a.cos()]
	}));
	points.push(lane);
	// A corner as wide as the gap starts at `node` (or ends at `lane`).
	points.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-3 && (a[1] - b[1]).abs() < 1e-3);
	points
}

/// Shortens `points` at either end where they lie inside the disc of
/// radius `r` around `c` (lines stop at a hollow node's rim).
fn trim(points: &mut Vec<[f32; 2]>, c: [f32; 2], r: f32) {
	if r <= 0.0 {
		return;
	}
	let dist = |p: [f32; 2]| (p[0] - c[0]).hypot(p[1] - c[1]);
	let inside = |p: [f32; 2]| dist(p) < r;
	let cut = |outer: [f32; 2], inner: [f32; 2]| {
		let (d0, d1) = (dist(outer), dist(inner));
		let t = if (d0 - d1).abs() < f32::EPSILON {
			0.0
		} else {
			(d0 - r) / (d0 - d1)
		};
		[outer[0] + (inner[0] - outer[0]) * t, outer[1] + (inner[1] - outer[1]) * t]
	};
	if points.last().is_some_and(|&p| inside(p)) {
		while points.len() >= 2 && inside(points[points.len() - 2]) {
			points.pop();
		}
		let n = points.len();
		if n < 2 {
			points.clear();
			return;
		}
		points[n - 1] = cut(points[n - 2], points[n - 1]);
	}
	if points.first().is_some_and(|&p| inside(p)) {
		while points.len() >= 2 && inside(points[1]) {
			points.remove(0);
		}
		if points.len() < 2 {
			points.clear();
			return;
		}
		points[0] = cut(points[1], points[0]);
	}
}

/// A filled disc.
fn disc(scene: &mut gfx::Scene, c: [f32; 2], r: f32, color: Rgba) {
	scene.fill(
		gfx::Rect::new(c[0] - r, c[1] - r, 2.0 * r, 2.0 * r),
		gfx::Radii::all(r),
		&gfx::Paint::Solid(color),
	);
}

/// A circle outline (`dash` for dashed) of radius `r` (stroke centered on
/// it).
fn circle(
	scene: &mut gfx::Scene,
	c: [f32; 2],
	r: f32,
	width: f32,
	color: Rgba,
	dash: Option<gfx::Dash>,
) {
	let n: u8 = 48;
	let points: Vec<[f32; 2]> = (0..=n)
		.map(|i| {
			let a = std::f32::consts::TAU * f32::from(i) / f32::from(n) - std::f32::consts::FRAC_PI_2;
			[c[0] + r * a.cos(), c[1] + r * a.sin()]
		})
		.collect();
	scene.stroke(&points, width, &gfx::Paint::Solid(color), dash, true);
}

/// Paints one row band of lanes. The geometry constants are px at the
/// graph's zoom (`--tn-zoom`), the scene is in window px: every length is
/// scaled by the cell's zoom.
fn paint_row(cx: &mut PaintCx<'_>, paint: &RowPaint, dark: bool) {
	let rect = cx.content;
	let z = cx.style.zoom();
	let (x0, top) = (rect.x, rect.y);
	let at = |lane: u16, y: Y| [x0 + lane_x(lane) * z, band_y(y, top, z)];
	let accent = Rgba::from(if dark { ACCENT_DARK } else { ACCENT_LIGHT });
	let scene = &mut *cx.scene;
	scene.push_clip(gfx::Rect::new(rect.x, rect.y - 1.0, rect.w, rect.h + 2.0), gfx::Radii::ZERO);
	let node = paint.node;
	let center = node.map(|n| at(n.lane, Y::Mid));
	let clearance = node.map_or(0.0, |n| n.kind.clearance() * z);
	// A commit's band: a faint strip of its lane color from the node to the
	// column's edge (the message cell's `.kg-bar` closes it).
	if let (Some(n), Some(c)) = (node, center)
		&& n.kind != NodeKind::Wip
	{
		let color = lane_color(n.color, dark);
		let (y, h) = (top + BAND_INSET * z, (ROW_H - 2.0 * BAND_INSET) * z);
		let right = rect.x + rect.w;
		let band = gfx::Paint::Solid(color.fade(if dark { 0.08 } else { 0.07 }));
		// From the center, or a merge ring's inner rim so its hole is tinted
		// whole.
		let left = if n.kind == NodeKind::Merge {
			c[0] - (DOT_R - RING_W) * z
		} else {
			c[0]
		};
		scene.fill(gfx::Rect::new(left, y, (right - left).max(0.0), h), gfx::Radii::ZERO, &band);
	}
	// Accent halo behind the checked-out commit.
	if let (Some(n), Some(c)) = (node, center)
		&& n.head
	{
		let r = (n.kind.rim() + 2.5) * z;
		disc(scene, c, r, accent.fade(if dark { 0.26 } else { 0.16 }));
	}
	// Faint connector from the chips to the node.
	if let (true, Some(n), Some(c)) = (paint.refs, node, center) {
		let end = c[0] - (n.kind.rim() + 2.0) * z;
		if end > x0 + 2.0 * z {
			let color = lane_color(n.color, dark).fade(if dark { 0.34 } else { 0.28 });
			scene.stroke(&[[x0, c[1]], [end, c[1]]], z, &gfx::Paint::Solid(color), None, false);
		}
	}
	// Lanes: those running down one lane first, so lines turning between
	// lanes at the node's height cross over them.
	let straight = paint.segments.iter().filter(|s| s.from == s.to);
	let turning = paint.segments.iter().filter(|s| s.from != s.to);
	for seg in straight.chain(turning) {
		let (a, b) = (at(seg.from, seg.from_y), at(seg.to, seg.to_y));
		let mut points = if seg.to_y == Y::Mid {
			elbow(b, a, ELBOW_R * z)
		} else {
			elbow(a, b, ELBOW_R * z)
		};
		if let Some(c) = center {
			trim(&mut points, c, clearance);
		}
		if points.len() >= 2 {
			let paint = gfx::Paint::Solid(lane_color(seg.color, dark));
			scene.stroke(&points, LINE_W * z, &paint, None, true);
		}
	}
	// Working-tree connectors (top to bottom), broken around a node on their
	// lane: one passing a hollow merge ring would show through it.
	let pattern = DASH.map(|d| d * z);
	let period = pattern[0] + pattern[1];
	for d in &paint.dashed {
		let (a, b) = (at(d.lane, d.from), at(d.lane, d.to));
		let (cut, resume) = center
			.filter(|c| (c[0] - a[0]).abs() < 0.01)
			.map_or((b[1], b[1]), |c| {
				let r = clearance.max(WIP_R * z) + z;
				(c[1] - r, c[1] + r)
			});
		let color = gfx::Paint::Solid(lane_color(d.color, dark).fade(0.8));
		for (y0, y1) in [(a[1], cut.min(b[1])), (resume.max(a[1]), b[1])] {
			if y1 - y0 > 0.01 {
				let dash =
					gfx::Dash { pattern: pattern.to_vec(), offset: (y0 - top).rem_euclid(period) };
				scene.stroke(&[[a[0], y0], [a[0], y1]], 1.5 * z, &color, Some(dash), false);
			}
		}
	}
	// The node.
	if let (Some(n), Some(c)) = (node, center) {
		let color = lane_color(n.color, dark);
		match n.kind {
			NodeKind::Dot => disc(scene, c, DOT_R * z, color),
			NodeKind::Merge => {
				let r = DOT_R * z;
				scene.ring(
					gfx::Rect::new(c[0] - r, c[1] - r, 2.0 * r, 2.0 * r),
					gfx::Radii::all(r),
					RING_W * z,
					&gfx::Paint::Solid(color),
				);
			},
			NodeKind::Avatar => {},
			NodeKind::Wip => {
				let dash = gfx::Dash { pattern: vec![2.4 * z, 1.9 * z], offset: 0.0 };
				circle(scene, c, (WIP_R - 0.75) * z, 1.5 * z, color, Some(dash));
			},
		}
		if n.head && n.kind != NodeKind::Avatar {
			circle(scene, c, (n.kind.rim() + 2.5) * z, z, accent.fade(0.55), None);
		}
		if n.local {
			let dash = gfx::Dash { pattern: vec![2.0 * z, 2.0 * z], offset: 0.0 };
			circle(scene, c, (n.kind.rim() + 2.0) * z, 1.2 * z, color.fade(0.85), Some(dash));
		}
	}
	scene.pop_clip();
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A branch label.
	fn label(kind: RefKind, name: &str, local: bool, remotes: &[&str], head: bool) -> RefLabel {
		RefLabel {
			kind,
			name: name.into(),
			local,
			remotes: remotes.iter().map(|r| (*r).to_owned()).collect(),
			head,
		}
	}

	#[test]
	fn window_covers_the_view_plus_overscan_and_clamps() {
		assert_eq!(window(0.0, 10.0 * ROW_H, 1000), 0..(10 + OVERSCAN));
		let w = window(100.0 * ROW_H, 10.0 * ROW_H, 1000);
		assert_eq!(w, (100 - OVERSCAN)..(110 + OVERSCAN));
		assert_eq!(window(995.5 * ROW_H, 10.0 * ROW_H, 1000), (995 - OVERSCAN)..1000);
		assert_eq!(window(0.0, 10.0 * ROW_H, 3), 0..3);
		assert_eq!(window(500.0, 10.0 * ROW_H, 0), 0..0);
		// A partial row at the bottom edge is rendered.
		assert_eq!(window(ROW_H / 2.0, 10.0 * ROW_H, 1000).end, 11 + OVERSCAN);
	}

	#[test]
	fn window_stays_small_for_huge_histories() {
		let w = window(1_500_000.0, 900.0, 100_000);
		assert!(w.len() <= 900 / 24 + 2 + 2 * OVERSCAN, "{w:?}");
		assert!(w.contains(&(1_500_000 / 24)));
	}

	#[test]
	fn reveal_leaves_visible_rows_alone() {
		assert_eq!(reveal_target(280.0, 0.0, 560.0), None);
		assert_eq!(reveal_target(0.0, 0.0, 560.0), None);
	}

	#[test]
	fn reveal_slides_near_rows_and_centers_far_ones() {
		// Just below the view: slides so the row sits a row above the edge.
		let (to, smooth) = reveal_target(560.0, 0.0, 560.0).unwrap();
		assert!(smooth);
		assert!((to - (560.0 + 2.0 * ROW_H - 560.0)).abs() < 0.01);
		// Just above: one row of context above it.
		let (to, smooth) = reveal_target(1000.0, 1010.0, 560.0).unwrap();
		assert!(smooth);
		assert!((to - (1000.0 - ROW_H)).abs() < 0.01);
		// Far away: centered, instantly.
		let (to, smooth) = reveal_target(28_000.0, 0.0, 560.0).unwrap();
		assert!(!smooth);
		assert!((to - (28_000.0 + ROW_H / 2.0 - 280.0)).abs() < 0.01);
		// Never above the top.
		assert_eq!(reveal_target(0.0, 5000.0, 560.0), Some((0.0, false)));
	}

	#[test]
	fn chips_fit_or_collapse_into_more() {
		assert_eq!(fit_chips(&[], 100.0, 4.0, 30.0), 0);
		assert_eq!(fit_chips(&[40.0, 40.0], 84.0, 4.0, 30.0), 2);
		// 40 + 4 + 40 + 4 + 30 > 100: one chip and +1.
		assert_eq!(fit_chips(&[40.0, 40.0, 40.0], 100.0, 4.0, 30.0), 1);
		assert_eq!(fit_chips(&[30.0, 30.0, 30.0, 30.0], 110.0, 4.0, 30.0), 2);
		// A single chip wider than the column still shows (ellipsized).
		assert_eq!(fit_chips(&[400.0], 100.0, 4.0, 30.0), 1);
		assert_eq!(fit_chips(&[400.0, 20.0], 100.0, 4.0, 30.0), 1);
	}

	#[test]
	fn chips_put_head_first_then_branches_remotes_tags_worktrees() {
		let refs = [
			label(RefKind::Tag, "v1", false, &[], false),
			label(RefKind::Worktree, "wt", false, &[], false),
			label(RefKind::Branch, "feature", false, &["origin"], false),
			label(RefKind::Branch, "dev", true, &[], false),
			label(RefKind::Branch, "main", true, &["origin"], true),
		];
		let chips = chips(&refs);
		let order: Vec<(ChipKind, &str)> = chips.iter().map(|c| (c.kind, c.name.as_str())).collect();
		assert_eq!(order, [
			(ChipKind::Local, "main"),
			(ChipKind::Local, "dev"),
			(ChipKind::Remote, "feature"),
			(ChipKind::Tag, "v1"),
			(ChipKind::Worktree, "wt"),
		]);
	}

	#[test]
	fn remote_only_chips_target_the_remote_branch() {
		let chip =
			Chip::of(&label(RefKind::Branch, "feature", false, &["upstream", "origin"], false));
		assert_eq!(chip.target(), "upstream/feature");
		let local = Chip::of(&label(RefKind::Branch, "feature", true, &["origin"], false));
		assert_eq!(local.target(), "feature");
	}

	#[test]
	fn elbows_run_level_from_the_node_and_turn_into_the_lane() {
		// Down and right: level out of the node, a 6 px corner, down the lane.
		let points = elbow([0.0, 0.0], [40.0, 12.0], 6.0);
		assert_eq!(points.first(), Some(&[0.0, 0.0]));
		assert_eq!(points.last(), Some(&[40.0, 12.0]));
		assert!((points[1][0] - 34.0).abs() < 1e-3 && points[1][1].abs() < 1e-3, "{points:?}");
		let turn = points[points.len() - 2];
		assert!((turn[0] - 40.0).abs() < 1e-3 && (turn[1] - 6.0).abs() < 1e-3, "{points:?}");
		// The corner is a quarter circle around (34, 6), and the line never
		// doubles back.
		for p in &points[1..points.len() - 1] {
			assert!(((p[0] - 34.0).hypot(p[1] - 6.0) - 6.0).abs() < 1e-3, "{p:?}");
		}
		assert!(
			points
				.windows(2)
				.all(|w| w[1][0] >= w[0][0] && w[1][1] >= w[0][1])
		);
		// Right and up (a lane from the right ending in the node).
		let points = elbow([0.0, 0.0], [18.0, -12.0], 6.0);
		assert!((points[1][0] - 12.0).abs() < 1e-3, "{points:?}");
		assert!(
			points
				.windows(2)
				.all(|w| w[1][0] >= w[0][0] && w[1][1] <= w[0][1])
		);
		// The corner shrinks to the room there is, with no repeated points.
		let tight = elbow([0.0, 0.0], [4.0, 12.0], 6.0);
		assert_eq!(tight.first(), Some(&[0.0, 0.0]));
		assert!(tight.windows(2).all(|w| w[0] != w[1]), "{tight:?}");
		// One lane: a straight line.
		assert_eq!(elbow([10.0, 0.0], [10.0, 14.0], 6.0), vec![[10.0, 0.0], [10.0, 14.0]]);
	}

	#[test]
	fn trim_stops_lines_at_the_rim() {
		let mut line = vec![[0.0, -14.0], [0.0, 0.0]];
		trim(&mut line, [0.0, 0.0], 4.0);
		assert_eq!(line.len(), 2);
		assert!((line[1][1] + 4.0).abs() < 0.01, "{line:?}");
		let mut out = vec![[0.0, 0.0], [0.0, 14.0]];
		trim(&mut out, [0.0, 0.0], 4.0);
		assert!((out[0][1] - 4.0).abs() < 0.01, "{out:?}");
		let mut turned = elbow([0.0, 0.0], [40.0, -14.0], 6.0);
		trim(&mut turned, [0.0, 0.0], 10.0);
		let start = turned[0];
		assert!((start[0] - 10.0).abs() < 0.01 && start[1].abs() < 0.01, "{start:?}");
		// Lines away from the node are untouched; a line inside vanishes.
		let mut away = vec![[20.0, -14.0], [20.0, 14.0]];
		trim(&mut away, [0.0, 0.0], 4.0);
		assert_eq!(away, vec![[20.0, -14.0], [20.0, 14.0]]);
		let mut inside = vec![[0.0, -1.0], [0.0, 1.0]];
		trim(&mut inside, [0.0, 0.0], 4.0);
		assert!(inside.is_empty());
	}

	#[test]
	fn dashed_connectors_run_from_each_wip_row_to_its_commit() {
		let wip = |lane: u8, target| Wip {
			linked: None,
			name: String::new(),
			staged: 1,
			unstaged: 0,
			conflicts: 0,
			lane: u16::from(lane),
			color: lane,
			target,
		};
		let wips = [wip(0, Some(2)), wip(1, Some(0)), wip(2, None)];
		// Row 0 (first WIP): its own connector leaves downwards.
		assert_eq!(links(&wips, 0), vec![Dashed {
			lane:  0,
			color: 0,
			from:  Y::Mid,
			to:    Y::Bottom,
		}]);
		// Row 1 (second WIP): the first passes by, its own leaves.
		assert_eq!(links(&wips, 1), vec![
			Dashed { lane: 0, color: 0, from: Y::Top, to: Y::Bottom },
			Dashed { lane: 1, color: 1, from: Y::Mid, to: Y::Bottom }
		]);
		// Commit row 0 (item 3) ends the second's connector; the first
		// passes on to commit row 2 (item 5) and ends there.
		assert_eq!(links(&wips, 3), vec![
			Dashed { lane: 0, color: 0, from: Y::Top, to: Y::Bottom },
			Dashed { lane: 1, color: 1, from: Y::Top, to: Y::Mid }
		]);
		assert_eq!(links(&wips, 5), vec![Dashed {
			lane:  0,
			color: 0,
			from:  Y::Top,
			to:    Y::Mid,
		}]);
		assert!(links(&wips, 6).is_empty());
	}

	#[test]
	fn lane_colors_cycle_the_palette_per_theme() {
		assert_eq!(lane_color(0, false), Rgba::from_u32(0x3d_6fff));
		assert_eq!(lane_color(0, true), Rgba::from_u32(0x5b_8dff));
		assert_eq!(lane_color(12, false), lane_color(2, false));
	}
}
