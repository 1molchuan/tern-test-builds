//! A git block's commit graph: search bar, resizable column header and the
//! virtualized history.
//!
//! The history is one scroller over a uniform virtual container: the engine
//! mounts only the rows in (and near) the view, so 100 000 commits cost the
//! same DOM as forty. A mounted row keeps its element while it stays in the
//! window; it refills in place when what it shows changes.
//!
//! Rows, top to bottom: the working-tree rows (the main worktree when
//! dirty, then every linked worktree and ovnfs checkout with changes, each
//! tied to its `HEAD`
//! row by a dashed line), the commits (ref chips, lanes, message, author,
//! date, SHA) and a footer (paging, end of history, the empty and loading
//! states). Selecting a working-tree row shows its staging and commit
//! composer in the inspector ([`super::changes`]); double-clicking a linked
//! worktree's takes the block to it. Each commit row paints its own band of
//! lanes from
//! [`stencil_git::graph::Row`]: a line between lanes runs horizontally at
//! the node's height and turns into the other lane's vertical with a
//! rounded corner; dots, hollow merge rings, avatars at the start of an
//! author's run, a halo of its lane's color on `HEAD` and a hairline ring on
//! unpushed commits; the message cell opens with the lane's bar.
//!
//! Keyboard: the history scroller is the block's focus home (one Tab stop,
//! `role="grid"`). J/K ↓/↑ and Space are the window's git keys; on the
//! focused list Home / End select the newest / oldest loaded commit, `PgUp` /
//! `PgDn` move a page and ⏎ moves focus into the inspector (Esc there comes
//! back). Esc in the search field closes it, focus returning to the list.

use std::{
	cell::Cell,
	path::{Path, PathBuf},
	rc::Rc,
	time::Duration,
};

use stencil_color::{Rgb8, Rgba};
use stencil_git::{
	graph::{Segment, Y},
	model::{Change, Commit, RefKind, RefLabel, Snapshot, WorktreeKind, short},
	ops::Op,
	repo::Selection,
};
use stencil_hash::HashSet;
use stencil_i18n::tr;
use stencil_kit::{Empty, MenuItem, Theme};
use stencil_math::Vec2;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, InlineStyle, Items, Key, NodeId, PaintCx, Painted, PointerButton,
	ScrollBehavior, Tag,
	css::{Length, Property as P, TransformFn},
	gfx, ui,
};

use super::{Origin, commit_row, fmt, menus, menus::RefTarget, ref_label, refdrag};
use crate::view::{
	Tern,
	stage::Stage,
	touch::{self, Haptic},
};

/// Row height (px).
const ROW_H: f32 = 24.0;
/// Row height on the phone (px): two lines, the subject over its refs,
/// SHA and author (`.gp .kg-row` in `git-repo-phone.css`).
const PHONE_ROW_H: f32 = 62.0;
/// How much larger the lanes draw on the phone (`.gp .kg-lanes`'s zoom).
const PHONE_LANES: f32 = 1.25;
/// The widest the lanes draw on the phone, as a share of the screen's
/// width: past it they are cut and fade (`.kg.clip`), so the subjects keep
/// their room in a repository of many branches.
const PHONE_LANES_SHARE: f32 = 0.3;
/// Room the phone's second line keeps beside the ref chips for the SHA and
/// author (px).
const PHONE_META_W: f32 = 150.0;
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
	root:             NodeId,
	/// The search field.
	input:            NodeId,
	/// "n of m".
	count:            NodeId,
	/// The header's column track (scrolls horizontally with the rows).
	track:            NodeId,
	/// The history scroller.
	scroller:         NodeId,
	/// `.kg-rows`, the rows' virtual container.
	rows:             NodeId,
	/// The footer under the last row.
	foot:             NodeId,
	/// Mounted rows.
	slots:            Vec<Slot>,
	/// What the rows show.
	model:            Option<Model>,
	/// Bumped when history, the repository, the columns or the
	/// working-tree rows' placement change: every slot refills.
	epoch:            u64,
	/// Bumped when only the working-tree rows' labels or counts change
	/// (every poll while files are edited): those rows refill, commit rows
	/// keep their nodes, so a click in progress on one is not lost.
	labels:           u64,
	/// The lane painters draw dark-theme colors.
	dark:             Rc<Cell<bool>>,
	/// Applied column widths and visibility.
	cols:             Option<Cols>,
	/// The footer shown.
	foot_is:          Option<Foot>,
	/// Search was open at the last sync.
	search:           bool,
	/// A column grip being dragged.
	resize:           Option<Resize>,
	/// The rows are the phone's (two lines, no bands): the lane painters
	/// read it.
	phone:            Rc<Cell<bool>>,
	/// The phone's pages ([`super::pages`]).
	pub(super) pages: super::pages::State,
}

/// One mounted row and its cells.
#[derive(Clone, Copy, Debug)]
struct Slot {
	/// The item it shows.
	item:   usize,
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
	/// `(epoch, labels)` last filled in (`labels` 0 for commit rows).
	shown:  Option<(u64, u64)>,
	/// Applied state classes.
	state:  RowState,
}

/// A row's selection and search classes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RowState {
	/// Selected.
	sel:    bool,
	/// Selected, as the rows above and below are (a contiguous run draws
	/// one plate).
	run:    (bool, bool),
	/// The selection's anchor (the keyboard ring's row).
	anchor: bool,
	/// A search hit.
	hit:    bool,
	/// The current search hit.
	cur:    bool,
	/// In the phone's range span: whether it is its newest and its oldest
	/// row.
	pick:   Option<(bool, bool)>,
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
	/// The root of a linked worktree or an ovnfs checkout (`None` for the
	/// main working tree).
	linked:    Option<PathBuf>,
	/// What `linked` is.
	kind:      WorktreeKind,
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
	refs:    f32,
	/// Lanes width.
	lanes:   f32,
	/// The lanes are wider than [`Cols::lanes`] and cut at its edge.
	clipped: bool,
	/// Message width (it gives way when the panel is narrow).
	msg:     f32,
	/// Author column shown.
	author:  bool,
	/// Date column shown.
	date:    bool,
	/// SHA column shown.
	sha:     bool,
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
	z:   stencil_ui::Zoom,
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
	/// The footer's height.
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
	/// An ovnfs checkout's `HEAD`.
	Checkout,
	/// A detached `HEAD`.
	Detached,
}

impl ChipKind {
	/// The chip of a working tree of `kind`.
	const fn of(kind: WorktreeKind) -> Self {
		match kind {
			WorktreeKind::Linked => Self::Worktree,
			WorktreeKind::Checkout => Self::Checkout,
		}
	}
}

impl Chip {
	/// The chip for `label`.
	fn of(label: &RefLabel) -> Self {
		let kind = match label.kind {
			RefKind::Branch if label.local => ChipKind::Local,
			RefKind::Branch => ChipKind::Remote,
			RefKind::Tag => ChipKind::Tag,
			RefKind::Worktree if label.checkout => ChipKind::Checkout,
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
			ChipKind::Checkout => 5,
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
		let (kind, local) = match self.kind {
			ChipKind::Local => (RefKind::Branch, true),
			ChipKind::Remote => (RefKind::Branch, false),
			ChipKind::Tag => (RefKind::Tag, false),
			ChipKind::Worktree | ChipKind::Checkout => (RefKind::Worktree, false),
			ChipKind::Detached => (RefKind::Head, false),
		};
		ref_label::icon(ref_label::Identity {
			kind,
			local,
			head: self.head,
			checkout: matches!(self.kind, ChipKind::Checkout),
		})
	}

	/// Its CSS kind class.
	const fn class(&self) -> &'static str {
		match self.kind {
			ChipKind::Local => "br",
			ChipKind::Remote => "rm",
			ChipKind::Tag => "tg",
			ChipKind::Worktree | ChipKind::Checkout => "wt",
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
				tr!("git.graph.value_double_click_to_check_out", value = &self.name)
			},
			ChipKind::Local => tr!(
				"git.graph.value_value2_double_click_to_check",
				value = &self.name,
				value2 = remotes()
			),
			ChipKind::Remote => tr!("git.graph.value_double_click_to_check_out", value = remotes()),
			ChipKind::Tag => tr!("git.graph.tag_value_double_click_to_check", value = &self.name),
			ChipKind::Worktree => {
				tr!("git.graph.worktree_value_double_click_to_open", value = &self.name)
			},
			ChipKind::Checkout => {
				tr!("git.graph.ovnfs_checkout_value_double_click_to", value = &self.name)
			},
			ChipKind::Detached => tr!("git.graph.detached_head").into_owned(),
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

/// Mounted row `item` of git block `id`'s graph.
fn slot(app: &Tern, id: u64, item: usize) -> Option<Slot> {
	graph(&app.stage, id).and_then(|g| g.slots.iter().find(|s| s.item == item).copied())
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
			<button class="kg-find" title={super::titled(&tr!("git.graph.find_commits"), crate::view::keymap::GitKey::Find)}
				on:click={move |app: &mut Tern, _| {
					super::with_repo(app, id, |repo, _| repo.open_search());
					app.render();
					focus_search(app, id);
				}}><i:search/><span>{tr!("git.graph.find_commits")}</span></button>
			<div class="kg-search">
				<i:search/>
				<input ref=input placeholder={tr!("git.graph.search_commits_by_message_author_or")} autocomplete="off" spellcheck="false"
					on:input={move |app: &mut Tern, ev| {
						let q = app.ui.input_value(ev.target).to_owned();
						super::with_repo(app, id, |repo, _| repo.set_search(&q));
						app.render();
					}}
					on:keydown={move |app: &mut Tern, ev| search_key(app, id, ev)}/>
				<span ref=count class="kg-count"/>
				<button class="icon-btn" title={super::spelled(&tr!("git.graph.previous_match"), "shift+enter")} aria-label={tr!("git.graph.previous_match")}
					on:click={move |app: &mut Tern, _| step_search(app, id, -1)}><i:chev-up/></button>
				<button class="icon-btn" title={super::spelled(&tr!("git.graph.next_match"), "enter")} aria-label={tr!("git.graph.next_match")}
					on:click={move |app: &mut Tern, _| step_search(app, id, 1)}><i:chev/></button>
				<button class="icon-btn" title={tr!("git.graph.close_esc")} aria-label={tr!("git.graph.close_search")}
					on:click={move |app: &mut Tern, _| close_search(app, id)}><i:x/></button>
			</div>
			<div class="kg-head">
				<div ref=track class="kg-track">
					<div class="kg-h kg-refs"><span>{tr!("git.graph.branch_tag")}</span><span ref=g_refs class="kg-grip"/></div>
					<div class="kg-h kg-lanes"><span>{tr!("git.graph.graph")}</span><span ref=g_lanes class="kg-grip"/></div>
					<div class="kg-h kg-msg"><span>{tr!("git.graph.commit_message")}</span><span ref=g_msg class="kg-grip"/></div>
					<div class="kg-h kg-author"><span>{tr!("git.graph.author")}</span></div>
					<div class="kg-h kg-date"><span>{tr!("git.graph.date")}</span></div>
					<div class="kg-h kg-sha"><span>{tr!("git.graph.sha")}</span></div>
				</div>
			</div>
			<div ref=scroller class="kg-scroll" tabindex="0" role="grid" aria-label={tr!("git.graph.commit_history")}
				on:keydown={move |app: &mut Tern, ev| list_key(app, id, ev)}>
				<div ref=rows class="kg-rows"/>
				<div ref=foot class="kg-foot"/>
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
	let on_phone = crate::view::phone::on(app);
	let ui = &mut app.ui;
	ui.style(r.root)
		.var("--kg-phone-row", Length::Px(PHONE_ROW_H))
		.var("--kg-phone-lanes", PHONE_LANES)
		.var("--kg-lane0", Length::Px(lane_x(0)))
		.var("--kg-line", Length::Px(LINE_W))
		.var("--kg-av-r", Length::Px(AVATAR_R))
		.var("--kg-av-ring", Length::Px(AVATAR_RING))
		.var("--kg-band-inset", Length::Px(BAND_INSET));
	ui.set_uniform_items(r.rows, 0, if on_phone { PHONE_ROW_H } else { ROW_H });
	ui.set_items(r.rows, Items {
		mount:   Box::new(move |app: &mut Tern, item| mount_row(app, id, item)),
		unmount: Box::new(move |app: &mut Tern, _, el| unmount_row(app, id, el)),
	});
	let dark = app.theme == Theme::Dark;
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return;
	};
	g.root = r.root;
	g.input = r.input;
	g.count = r.count;
	g.track = r.track;
	g.scroller = r.scroller;
	g.rows = r.rows;
	g.foot = r.foot;
	g.dark.set(dark);
}

/// Builds the (detached) row of item `item` of git block `id`'s graph,
/// filled, with its handlers.
fn mount_row(app: &mut Tern, id: u64, item: usize) -> NodeId {
	let Some(rows) = graph(&app.stage, id).map(|g| g.rows) else {
		return app.ui.create(Tag::Div);
	};
	let ui = &mut app.ui;
	let r = ui!(ui, rows =>
		<div class="kg-row">
			<div ref=refs class="kg-c kg-refs"/>
			<div ref=lanes class="kg-c kg-lanes"/>
			<div ref=msg class="kg-c kg-msg"/>
			<div ref=author class="kg-c kg-author"/>
			<div ref=date class="kg-c kg-date"/>
			<div ref=sha class="kg-c kg-sha"/>
		</div>
	);
	ui.on(r.root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		row_click(app, id, item, ev);
	});
	ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		if ev.button == PointerButton::Secondary
			|| (ev.button == PointerButton::Primary && ev.mods.secondary)
		{
			row_menu(app, id, item, ev.x, ev.y);
			ev.prevent();
			ev.stop();
		} else if ev.button == PointerButton::Primary {
			row_press(app, id, item);
		}
	});
	ui.on(r.root, EventKind::DblClick, move |app: &mut Tern, _| {
		row_open(app, id, item);
	});
	ui.on(r.root, EventKind::ForceClick, move |app: &mut Tern, ev: &mut Event| {
		row_peek(app, id, item, ev);
	});
	ui.detach(r.root);
	let slot = Slot {
		item,
		root: r.root,
		refs: r.refs,
		lanes: r.lanes,
		msg: r.msg,
		author: r.author,
		date: r.date,
		sha: r.sha,
		shown: None,
		state: RowState::default(),
	};
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return r.root;
	};
	g.slots.push(slot);
	let wips = g.model.as_ref().map_or_default(|m| m.wips.clone());
	let key = (g.epoch, if item < wips.len() { g.labels } else { 0 });
	if let Some(snap) = super::repo(app, id).map(|r| Rc::clone(&r.snap)) {
		fill(app, id, slot, &snap, &wips);
		if let Some(s) = graph_mut(&mut app.stage, id).and_then(|g| g.slots.last_mut()) {
			s.shown = Some(key);
		}
		sync_states(app, id, &snap, wips.len());
	}
	r.root
}

/// Releases git block `id`'s row `el`.
fn unmount_row(app: &mut Tern, id: u64, el: NodeId) {
	if let Some(g) = graph_mut(&mut app.stage, id) {
		g.slots.retain(|s| s.root != el);
	}
	app.ui.remove(el);
}

// -------------------------------------------------------------------- sync

/// Syncs git block `id`'s graph with its repository.
pub fn sync(app: &mut Tern, id: u64) {
	sync_phone(app, id);
	sync_search(app, id);
	sync_cols(app, id);
	sync_model(app, id);
	refresh(app, id);
	reveal(app, id);
}

/// Follows the phone shell coming or going: the rows refill as the phone's
/// two-line rows (or the desktop's) and the lanes repaint.
fn sync_phone(app: &mut Tern, id: u64) {
	let on = crate::view::phone::on(app);
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return;
	};
	if g.phone.get() == on {
		return;
	}
	g.phone.set(on);
	g.epoch += 1;
	for slot in &g.slots {
		app.ui.mark_paint(slot.lanes);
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
/// End select the newest / oldest loaded commit, `PgUp` / `PgDn` move a page,
/// ⏎ moves focus into the inspector.
fn list_key(app: &mut Tern, id: u64, ev: &mut Event) {
	if ev.mods.primary
		|| ev.mods.secondary
		|| ev.mods.alt
		|| Some(ev.target) != graph(&app.stage, id).map(|g| g.scroller)
	{
		return;
	}
	let Some(scroller) = graph(&app.stage, id).map(|g| g.scroller) else {
		return;
	};
	let page = ((app.ui.local_rect(scroller).h / ROW_H) as isize - 1).max(1);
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
	let query = search.map_or_default(|s| s.query.clone());
	let no_matches = search.is_some_and(|s| !s.query.trim().is_empty() && s.hits.is_empty());
	let count = match search {
		Some(s) if s.query.trim().is_empty() => String::new(),
		Some(s) if s.hits.is_empty() => tr!("git.graph.no_matches").into_owned(),
		Some(s) => tr!("git.graph.value_of_count", value = s.cur + 1, count = s.hits.len()),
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
	app.ui.toggle_class(g.count, "none", no_matches);
	app.ui.set_text(g.count, &count);
}

/// The column widths the settings and git block `id`'s lane count ask
/// for.
fn cols(app: &Tern, id: u64) -> Cols {
	let s = &app.session.settings.git;
	let auto = auto_lanes(super::repo(app, id).map_or(1, |r| r.snap.layout.width.max(1)));
	// The phone has no column heads to drag: its lanes size themselves, up
	// to a share of the screen.
	let lanes = if crate::view::phone::on(app) {
		auto.min((app.ui.viewport.w * PHONE_LANES_SHARE / PHONE_LANES).max(LANES_MIN))
	} else {
		s.graph_column_width.map_or(auto, |w| w.max(LANES_MIN))
	};
	Cols {
		refs: s.ref_column_width.max(REFS_MIN),
		lanes,
		clipped: lanes < auto,
		msg: s.message_column_width.max(MSG_MIN),
		author: s.show_commit_author,
		date: s.show_commit_date,
		sha: s.show_commit_sha,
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
	ui.toggle_class(root, "clip", next.clipped);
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
			kind: WorktreeKind::Linked,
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
			kind: wt.kind,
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
/// rows changed: the rows and the footer.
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
			set_foot(app, id, Foot::None);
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
	let history = repo.history();
	set_foot(app, id, foot);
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

/// Sizes git block `id`'s footer and rebuilds it when its kind changed.
fn set_foot(app: &mut Tern, id: u64, foot: Foot) {
	let Some(g) = graph_mut(&mut app.stage, id) else {
		return;
	};
	let node = g.foot;
	let ui = &mut app.ui;
	ui.style(node).set(P::Height, foot.height());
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
				let refs = if i.is_multiple_of(4) {
					(i * 37 % 50) + 44
				} else {
					0
				};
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
			let empty = Empty::default()
				.icon(Icon::Commit)
				.title(tr!("git.graph.no_commits_yet"))
				.body(tr!("git.graph.stage_files_and_write_a_message"))
				.skin(stencil_kit::EmptySkin {
					root: "kg-empty",
					icon: "kg-empty-mark",
					title: "kg-empty-t",
					body: "kg-empty-s",
					..Default::default()
				})
				.mount(ui, node);
			let go = ui!(ui, empty.actions =>
				<button class="btn sm accent"
					on:click={move |app: &mut Tern, _| select_tree(app, id, None)}><i:diff/>{tr!("git.graph.review_changes")}</button>
			).root;
			if !dirty {
				ui.set_attr(go, "disabled", true);
				ui.set_attr(go, "title", tr!("git.graph.the_working_tree_is_clean"));
			}
		},
		Foot::Loading => {
			ui.add_class(node, "paging");
			ui!(ui, node => <div class="kg-note"><span class="kg-spin"/>{tr!("git.graph.loading_older_commits")}</div>);
		},
		Foot::More => {
			ui.add_class(node, "paging");
			ui!(ui, node =>
				<button class="btn sm kg-more" on:click={move |app: &mut Tern, _| {
					super::with_repo(app, id, |repo, _| repo.load_more());
					app.render();
				}}><i:download/>{tr!("git.graph.load_more_commits")}</button>
			);
		},
		Foot::End(n) => {
			ui.add_class(node, "paging");
			let label = tr!("git.graph.beginning_of_history_count", count = *n);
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
	let wips = g.model.as_ref().map_or_default(|m| m.wips.len());
	let (scroller, rows) = (g.scroller, g.rows);
	let z = app.ui.zoom_of(scroller);
	let height = z.local(app.ui.rect(scroller).h);
	let (left, top) = {
		let s = app.ui.node(scroller).scroll;
		(s.x, s.y)
	};
	let y = z.local(app.ui.item_top(rows, wips + row));
	if let Some((to, smooth)) = reveal_target(y, z.local(top), height) {
		let behavior = if smooth {
			ScrollBehavior::Smooth
		} else {
			ScrollBehavior::Instant
		};
		app.ui.scroll_to(scroller, left, z.window(to), behavior);
	}
}

/// Follows a scroll of git block `id`'s history: slides the header, pages
/// in older history near the end of the rows the engine wants mounted.
fn on_scroll(app: &mut Tern, id: u64) {
	let Some(g) = graph(&app.stage, id) else {
		return;
	};
	let (scroller, track, root, rows) = (g.scroller, g.track, g.root, g.rows);
	let wips = g.model.as_ref().map_or_default(|m| m.wips.len());
	let (left, top) = {
		let s = app.ui.node(scroller).scroll;
		(s.x, s.y)
	};
	let x = app.ui.zoom_of(scroller).local(-left);
	app.ui
		.style(track)
		.set(P::Transform, TransformFn::translate_x(x));
	app.ui.toggle_class(root, "scrolled", top > 1.0);
	let Some(repo) = super::repo(app, id) else {
		return;
	};
	let total = wips + repo.snap.commits.len();
	let end = app.ui.wanted_items(rows).end;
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

/// Sizes git block `id`'s rows, refills the mounted ones whose content
/// changed and updates their state classes.
fn refresh(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("graph_refresh", id).entered();
	let Some(rows) = graph(&app.stage, id).map(|g| g.rows) else {
		return;
	};
	// Rows are `ROW_H` px at the graph's zoom (the phone's, `PHONE_ROW_H`).
	let row_h = if crate::view::phone::on(app) {
		PHONE_ROW_H
	} else {
		ROW_H
	};
	let Some(snap) = super::repo(app, id).map(|r| Rc::clone(&r.snap)) else {
		app.ui.set_uniform_items_css(rows, 0, row_h);
		return;
	};
	let Some(g) = graph(&app.stage, id) else {
		return;
	};
	let wips = g.model.as_ref().map_or_default(|m| m.wips.clone());
	let total = wips.len() + snap.commits.len();
	app.ui.set_uniform_items_css(rows, total, row_h);
	let (epoch, labels) = (g.epoch, g.labels);
	let stale: Vec<Slot> = g
		.slots
		.iter()
		.filter(|s| {
			s.item < total && s.shown != Some((epoch, if s.item < wips.len() { labels } else { 0 }))
		})
		.copied()
		.collect();
	for slot in stale {
		fill(app, id, slot, &snap, &wips);
		let key = (epoch, if slot.item < wips.len() { labels } else { 0 });
		if let Some(s) = graph_mut(&mut app.stage, id)
			.and_then(|g| g.slots.iter_mut().find(|s| s.root == slot.root))
		{
			s.shown = Some(key);
		}
	}
	sync_states(app, id, &snap, wips.len());
}

/// Toggles `.sel`, `.hit` and `.cur` on git block `id`'s displayed rows.
fn sync_states(app: &mut Tern, id: u64, snap: &Snapshot, wips: usize) {
	let picks = super::pages::picked(app, id);
	let Tern { ui, session, stage, .. } = app;
	let Some(view) = stage.git_mut(id) else {
		return;
	};
	let Some(repo) = session.repos.get(&view.root) else {
		return;
	};
	let g = &mut view.graph;
	// The selected working tree: `Some(None)` the block's own, `Some(root)`
	// a linked one's.
	let anchor = match &repo.sel {
		Selection::Commits { anchor, .. } => Some(anchor.as_str()),
		_ => None,
	};
	let (ids, tree): (HashSet<&str>, Option<Option<&Path>>) = match &repo.sel {
		Selection::Commits { ids, .. } => (ids.iter().map(String::as_str).collect(), None),
		Selection::Wip => (HashSet::default(), Some(None)),
		Selection::Worktree(root) => (HashSet::default(), Some(Some(root.as_path()))),
		Selection::None => (HashSet::default(), None),
	};
	let (hits, cur): (&[usize], Option<usize>) = repo
		.search
		.as_ref()
		.map_or_default(|s| (s.hits.as_slice(), s.hits.get(s.cur).copied()));
	for slot in &mut g.slots {
		let item = slot.item;
		let state = if item < wips {
			let sel = g
				.model
				.as_ref()
				.and_then(|m| m.wips.get(item))
				.is_some_and(|w| tree == Some(w.linked.as_deref()));
			RowState { sel, run: (false, false), anchor: sel, hit: false, cur: false, pick: None }
		} else {
			let row = item - wips;
			let id = snap.commits.get(row).map_or_default(|c| c.id.as_str());
			let at = picks.iter().position(|p| p == id);
			let sel = ids.contains(id);
			let selected = |at: Option<usize>| {
				at.and_then(|at| snap.commits.get(at))
					.is_some_and(|c| ids.contains(c.id.as_str()))
			};
			RowState {
				sel,
				run: (sel && selected(row.checked_sub(1)), sel && selected(row.checked_add(1))),
				anchor: sel && anchor == Some(id),
				hit: hits.binary_search(&row).is_ok(),
				cur: cur == Some(row),
				pick: at.map(|i| (i == 0, i + 1 == picks.len())),
			}
		};
		if state != slot.state {
			ui.toggle_class(slot.root, "sel", state.sel);
			ui.toggle_class(slot.root, "sel-up", state.run.0);
			ui.toggle_class(slot.root, "sel-down", state.run.1);
			ui.toggle_class(slot.root, "anchor", state.anchor);
			ui.toggle_class(slot.root, "hit", state.hit);
			ui.toggle_class(slot.root, "cur", state.cur);
			ui.toggle_class(slot.root, "gp-pick", state.pick.is_some());
			ui.toggle_class(slot.root, "gp-pick-top", state.pick.is_some_and(|p| p.0));
			ui.toggle_class(slot.root, "gp-pick-end", state.pick.is_some_and(|p| p.1));
			slot.state = state;
		}
	}
}

// -------------------------------------------------------------------- rows

/// Fills mounted row `slot` of git block `id` with its item (a
/// working-tree row or a commit).
fn fill(app: &mut Tern, id: u64, slot: Slot, snap: &Snapshot, wips: &[Wip]) {
	let item = slot.item;
	let ui = &mut app.ui;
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
	set_lanes(app, id, slot.lanes, paint);
	let ui = &mut app.ui;
	match &wip.linked {
		None => {
			let label = if wip.name.is_empty() {
				tr!("git.graph.working_tree").into_owned()
			} else {
				wip.name.clone()
			};
			ui!(ui, slot.msg => <span class="kg-wip-ic"><i:pen/></span>);
			ui!(ui, slot.msg => <span class="kg-subj">{label}</span>);
			let counts = ui!(ui, slot.msg => <span class="kg-counts"/>).root;
			if wip.conflicts > 0 {
				ui!(ui, counts => <span class="cnt cf">{tr!("git.graph.count_plural_one_conflict_other_conflicts", count = wip.conflicts)}</span>);
			}
			if wip.staged > 0 {
				ui!(ui, counts => <span class="cnt st">{tr!("git.graph.value_staged", value = wip.staged)}</span>);
			}
			if wip.unstaged > 0 {
				ui!(ui, counts => <span class="cnt un">{tr!("git.graph.value_unstaged", value = wip.unstaged)}</span>);
			}
			ui.set_attr(slot.root, "title", tr!("git.graph.working_tree_click_to_review_and"));
		},
		Some(path) => {
			let chip = Chip {
				kind:    ChipKind::of(wip.kind),
				name:    wip.name.clone(),
				remotes: Vec::new(),
				head:    false,
			};
			let (icon, what) = (chip.icon(), noun(wip.kind));
			ui!(ui, slot.msg => <span class="kg-wip-ic wt">{icon}</span>);
			ui!(ui, slot.msg => <span class="kg-subj">{tr!("git.graph.uncommitted_changes_in_value", value = &wip.name)}</span>);
			let counts = ui!(ui, slot.msg => <span class="kg-counts"/>).root;
			// The phone's row has no Branch/Tag column: the chip leads the
			// counts on its second line.
			let host = if crate::view::phone::on(app) {
				counts
			} else {
				slot.refs
			};
			let wrap = ui!(&mut app.ui, host => <div class="kg-chips"/>).root;
			mount_chip_el(app, wrap, &chip, wip.color);
			let ui = &mut app.ui;
			ui!(ui, counts =>
				<span class="cnt wt">{tr!("git.graph.count_plural_one_change_other_changes", count = wip.staged)}</span>
			);
			ui.set_attr(
				slot.root,
				"title",
				tr!(
					"git.graph.value_click_to_review_and_commit",
					value = stencil_i18n::Arg::display(&path.display()),
					what = &what
				),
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
	let (lane, color) = layout.map_or_default(|l| (l.lane, l.color));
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
		segments: layout.map_or_default(|l| l.segments.clone()),
		node:     Some(Node { lane, color, kind, head, local: commit.local }),
		dashed:   links,
		refs:     !chips.is_empty(),
	};
	set_lanes(app, id, slot.lanes, paint);
	if avatar {
		let av = commit_row::author(app, slot.lanes, commit, &format!("kg-av l{color}"));
		let x = lane_x(lane) - AVATAR_R;
		app.ui.style(av).set(P::Left, x);
		app.ui.toggle_class(av, "head", head);
	}
	// Message (after the lane bar closing the band), author, date, SHA.
	let ui = &mut app.ui;
	ui!(ui, slot.msg => <span class="kg-bar" class={&format!("l{color}")}/>);
	commit_row::subject(app, slot.msg, commit, "kg-subj");
	let ui = &mut app.ui;
	if !commit.summary.is_empty() {
		ui!(ui, slot.msg => <span class="kg-sum">{commit.summary.clone()}</span>);
	}
	// The phone's second line always names the author.
	if app.session.settings.git.show_commit_author || crate::view::phone::on(app) {
		commit_row::author(app, slot.author, commit, "sm");
		let ui = &mut app.ui;
		ui!(ui, slot.author => <span class="nm">{commit.author.clone()}</span>);
	}
	let ui = &mut app.ui;
	ui.set_text(slot.date, &fmt::short_date(commit.time, fmt::now()));
	ui.set_attr(slot.date, "title", fmt::date(commit.time));
	ui.set_text(slot.sha, short(&commit.id));
	if commit.local {
		ui.set_attr(slot.root, "title", tr!("git.graph.not_pushed_to_any_remote"));
	}
}

/// Mounts `chips` of commit `commit` into the Branch/Tag cell `cell` of git
/// block `id`, collapsing what does not fit into a `+N` chip (on the phone,
/// what fits the second line beside the SHA and author).
fn mount_chips(app: &mut Tern, id: u64, cell: NodeId, chips: &[Chip], color: u8, commit: &str) {
	let cols = graph(&app.stage, id).and_then(|g| g.cols);
	let avail = if crate::view::phone::on(app) {
		let lanes = cols.map_or(LANES_MIN, |c| c.lanes) * PHONE_LANES;
		app.ui.viewport.w - lanes - PHONE_META_W
	} else {
		cols.map_or(REFS_DEFAULT, |c| c.refs) - REFS_PAD
	};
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
	let el = ref_label::mount_base(
		app,
		parent,
		"kg-chip",
		chip.icon(),
		&chip.name,
		ref_label::LabelClass::Named,
	);
	let ui = &mut app.ui;
	ui.set_attr(el, "title", chip.title());
	ui.add_class(el, chip.class());
	ui.add_class(el, &format!("l{color}"));
	ui.toggle_class(el, "head", chip.head);
	let badge = match chip.kind {
		ChipKind::Local if !chip.remotes.is_empty() => true,
		ChipKind::Remote => chip.remotes.len() > 1,
		_ => false,
	};
	if badge {
		let rb = ui!(ui, el => <span class="rb"><i:globe/></span>).root;
		if chip.remotes.len() > 1 {
			ui!(ui, rb => <span class="n">{chip.remotes.len().to_string()}</span>);
		}
		if chip.kind == ChipKind::Remote {
			ui.add_class(rb, "count-only");
		}
	}
	el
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
			ChipKind::Worktree | ChipKind::Checkout | ChipKind::Detached => {},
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
			|| (ev.button == PointerButton::Primary && ev.mods.secondary)
		{
			ev.prevent();
			ev.stop();
			touch::haptic(app, Haptic::Medium);
			chip_menu(app, id, &c, ev.x, ev.y);
		}
	});
}

/// What the UI calls a working tree of `kind`.
fn noun(kind: WorktreeKind) -> std::borrow::Cow<'static, str> {
	match kind {
		WorktreeKind::Linked => tr!("git.graph.worktree"),
		WorktreeKind::Checkout => tr!("git.graph.checkout"),
	}
}

/// Double-click on a chip in git block `id`: checks the ref out (tags
/// detached) or opens the worktree or checkout.
fn chip_open(app: &mut Tern, id: u64, chip: &Chip) {
	let op = match chip.kind {
		ChipKind::Local if chip.head => return,
		ChipKind::Local | ChipKind::Remote => Op::Checkout(chip.target()),
		ChipKind::Tag => Op::CheckoutDetached(chip.name.clone()),
		ChipKind::Worktree | ChipKind::Checkout => {
			if let Some((_, path)) = worktree(app, id, chip) {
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

/// The kind and root of the linked worktree or ovnfs checkout `chip` names
/// in git block `id`'s repository.
fn worktree(app: &Tern, id: u64, chip: &Chip) -> Option<(WorktreeKind, PathBuf)> {
	super::repo(app, id).and_then(|r| {
		r.snap
			.worktrees
			.iter()
			.find(|w| ChipKind::of(w.kind) == chip.kind && w.name == chip.name)
			.map(|w| (w.kind, w.path.clone()))
	})
}

/// Takes git block `id` to the linked worktree or ovnfs checkout at `path`,
/// in place (its toolbar's Back returns).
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
		ChipKind::Worktree | ChipKind::Checkout => {
			let Some((kind, path)) = worktree(app, id, chip) else {
				return;
			};
			let open = path.clone();
			let items = vec![
				MenuItem::new(tr!("git.graph.open_value", value = noun(kind)))
					.lead(Icon::Open)
					.on_click(move |app: &mut Tern| open_worktree(app, id, &open)),
				MenuItem::new(tr!("git.graph.copy_path"))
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
		MenuItem::new(tr!("git.graph.commit_actions"))
			.lead(Icon::Commit)
			.on_click(move |app: &mut Tern| {
				if let Some(origin) = Origin::block(app, id) {
					menus::commit(app, &origin, &commit, x, y);
				}
			}),
	);
	menus::toggle_below(app, anchor, items);
}

/// Selects a working tree of git block `id` for its inspector: the linked
/// worktree at root `linked`, else the block's own.
fn select_tree(app: &mut Tern, id: u64, linked: Option<PathBuf>) {
	super::with_repo(app, id, |repo, _| match linked {
		Some(root) => repo.select_worktree(root),
		None => repo.select_wip(),
	});
	app.render();
}

/// A click on item row `item` of git block `id`: selects its commit
/// (Shift extends, ⌘ toggles) or working tree.
fn row_click(app: &mut Tern, id: u64, item: usize, ev: &Event) {
	if refdrag::swallow_click(app) {
		return;
	}
	let ranging = super::pages::ranging(app, id);
	match target(app, id, item) {
		Some(Target::Commit(commit)) if ranging => super::pages::range_tap(app, id, &commit),
		Some(Target::Commit(commit)) => {
			let (extend, toggle) = (ev.mods.shift, ev.mods.primary);
			super::with_repo(app, id, |repo, _| repo.select_commit(&commit, extend, toggle));
			app.render();
		},
		Some(Target::Wip(_)) if ranging => {},
		Some(Target::Wip(linked)) => select_tree(app, id, linked),
		None => {},
	}
}

/// A primary press on item row `item` of git block `id`: a working tree
/// selects on press, like a native list row, so the refill a status
/// refresh brings (its counts change while files are edited, and every
/// time the window regains focus) cannot take the release's click away.
/// Commit rows select on click (Shift / ⌘ extend there).
fn row_press(app: &mut Tern, id: u64, item: usize) {
	if super::pages::ranging(app, id) {
		return;
	}
	if let Some(Target::Wip(linked)) = target(app, id, item) {
		select_tree(app, id, linked);
	}
}

/// A double-click on item row `item` of git block `id`: the row of a linked
/// worktree or an ovnfs checkout takes the block to it.
fn row_open(app: &mut Tern, id: u64, item: usize) {
	if let Some(Target::Wip(Some(root))) = target(app, id, item) {
		open_worktree(app, id, &root);
	}
}

/// Right-click on item row `item` of git block `id`: selects an
/// unselected commit and opens its menu, or selects a working tree.
fn row_menu(app: &mut Tern, id: u64, item: usize, x: f32, y: f32) {
	let phone = crate::view::phone::on(app);
	match target(app, id, item) {
		// On the phone a long press lifts the commit's peek over its
		// actions; tapping the peek opens its page.
		Some(Target::Commit(commit)) if phone => {
			if let Some(s) = slot(app, id, item) {
				super::peek::open_phone(app, id, &commit, s.root);
			}
		},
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
		Some(Target::Wip(linked)) => select_tree(app, id, linked),
		None => {},
	}
}

/// Force click on item row `item` of git block `id` (or a ref chip on
/// it): peeks at its commit; the release then does not click.
fn row_peek(app: &mut Tern, id: u64, item: usize, ev: &mut Event) {
	let Some(s) = slot(app, id, item) else {
		return;
	};
	if let Some(Target::Commit(commit)) = target(app, id, item)
		&& super::peek::open(app, id, &commit, s.root, ev.x)
	{
		ev.prevent();
		ev.stop();
	}
}

/// The mounted row of commit `commit` in git block `id`'s graph, if it is
/// in the window.
pub fn row_of(app: &Tern, id: u64, commit: &str) -> Option<NodeId> {
	graph(&app.stage, id)?.slots.iter().find_map(|s| {
		matches!(target(app, id, s.item), Some(Target::Commit(c)) if c == commit).then_some(s.root)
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
	let z = app.ui.zoom_of(cell);
	let w0 = z.local(app.ui.rect(cell).w).round();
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
	let w = (r.w0 + r.z.local(ev.x - r.x0)).round();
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
	/// The checked-out commit (a halo in its lane's color).
	head:  bool,
	/// Unpushed (a hairline ring).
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
fn set_lanes(app: &mut Tern, id: u64, cell: NodeId, paint: RowPaint) {
	let Some((dark, phone)) =
		graph(&app.stage, id).map(|g| (Rc::clone(&g.dark), Rc::clone(&g.phone)))
	else {
		return;
	};
	app.ui.set_painted(cell, Lanes { paint, dark, phone });
}

/// A row's lanes, in the graph's shared theme.
struct Lanes {
	paint: RowPaint,
	dark:  Rc<Cell<bool>>,
	/// The phone's rows: no band, no connector to the chips.
	phone: Rc<Cell<bool>>,
}

impl Painted for Lanes {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		paint_row(cx, &self.paint, self.dark.get(), self.phone.get());
	}

	/// Bands overlap the neighboring rows by half a pixel.
	fn ink(&self, _border_box: gfx::Rect) -> Option<gfx::Rect> {
		None
	}
}

/// The y of height `y` in a row band `h` window px tall starting at `top`
/// (edges overlap the neighbors by half a pixel so bands join without
/// seams).
fn band_y(y: Y, top: f32, h: f32) -> f32 {
	match y {
		Y::Top => top - 0.5,
		Y::Mid => top + h / 2.0,
		Y::Bottom => top + h + 0.5,
	}
}

/// Points from `node`, a point at the node's height, to `lane`, a point on
/// another lane's vertical: a straight line when they share a lane or a
/// height, else an elbow: horizontal from `node`, then a quarter circle of
/// radius up to `r` into `lane`'s vertical.
fn elbow(node: Vec2, lane: Vec2, r: f32) -> Vec<Vec2> {
	let d = lane - node;
	if d.x.abs() < 0.01 || d.y.abs() < 0.01 {
		return vec![node, lane];
	}
	let r = r.min(d.x.abs()).min(d.y.abs());
	let (sx, sy) = (d.x.signum(), d.y.signum());
	// The corner's center: `r` short of the lane, `r` past the node's height.
	let c = Vec2::new(lane.x - sx * r, node.y + sy * r);
	let steps: u8 = 12;
	let mut points = Vec::with_capacity(usize::from(steps) + 3);
	points.push(node);
	points.extend((0..=steps).map(|i| {
		let a = std::f32::consts::FRAC_PI_2 * f32::from(i) / f32::from(steps);
		Vec2::new(c.x + sx * r * a.sin(), c.y - sy * r * a.cos())
	}));
	points.push(lane);
	// A corner as wide as the gap starts at `node` (or ends at `lane`).
	points.dedup_by(|a, b| (*a - *b).abs().max_element() < 1e-3);
	points
}

/// Shortens `points` at either end where they lie inside the disc of
/// radius `r` around `c` (lines stop at a hollow node's rim).
fn trim(points: &mut Vec<Vec2>, c: Vec2, r: f32) {
	if r <= 0.0 {
		return;
	}
	let dist = |p: Vec2| p.distance(c);
	let inside = |p: Vec2| dist(p) < r;
	let cut = |outer: Vec2, inner: Vec2| {
		let (d0, d1) = (dist(outer), dist(inner));
		let t = if (d0 - d1).abs() < f32::EPSILON {
			0.0
		} else {
			(d0 - r) / (d0 - d1)
		};
		outer + (inner - outer) * t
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
fn disc(scene: &mut gfx::Scene, c: Vec2, r: f32, color: Rgba) {
	scene.fill(
		gfx::Rect::from_center_size(c, gfx::Size::new(2.0 * r, 2.0 * r)),
		gfx::Radii::all(r),
		&gfx::Paint::Solid(color),
	);
}

/// A circle outline (`dash` for dashed) of radius `r` (stroke centered on
/// it).
fn circle(
	scene: &mut gfx::Scene,
	c: Vec2,
	r: f32,
	width: f32,
	color: Rgba,
	dash: Option<gfx::Dash>,
) {
	let n: u8 = 48;
	let points: Vec<gfx::Vec2> = (0..=n)
		.map(|i| {
			let a = std::f32::consts::TAU * f32::from(i) / f32::from(n) - std::f32::consts::FRAC_PI_2;
			c + gfx::Vec2::new(r * a.cos(), r * a.sin())
		})
		.collect();
	scene.stroke(&points, width, &gfx::Paint::Solid(color), dash, true);
}

/// Paints one row band of lanes. The geometry constants are px at the
/// graph's zoom (`--tn-zoom`), the scene is in window px: every length is
/// scaled by the cell's zoom.
fn paint_row(cx: &mut PaintCx<'_>, paint: &RowPaint, dark: bool, phone: bool) {
	let rect = cx.content;
	let z = cx.style.zoom();
	let (x0, top) = (rect.x, rect.y);
	// The cell runs the row's height: `ROW_H` at the zoom on the desktop,
	// two lines on the phone.
	let h = rect.h;
	let at = |lane: u16, y: Y| [x0 + lane_x(lane) * z, band_y(y, top, h)];
	let scene = &mut *cx.scene;
	scene.push_clip(gfx::Rect::new(rect.x, rect.y - 1.0, rect.w, rect.h + 2.0), gfx::Radii::ZERO);
	let node = paint.node;
	let center = node.map(|n| at(n.lane, Y::Mid));
	let clearance = node.map_or_default(|n| n.kind.clearance() * z);
	// A halo of its own lane's color behind the checked-out commit (the
	// row's one hue).
	if let (Some(n), Some(c)) = (node, center)
		&& n.head
	{
		let r = (n.kind.rim() + 2.5) * z;
		let color = lane_color(n.color, dark);
		disc(scene, gfx::Vec2::from(c), r, color.fade(if dark { 0.26 } else { 0.16 }));
	}
	// Faint connector from the chips to the node.
	if let (true, false, Some(n), Some(c)) = (paint.refs, phone, node, center) {
		let end = c[0] - (n.kind.rim() + 2.0) * z;
		if end > x0 + 2.0 * z {
			let color = lane_color(n.color, dark).fade(if dark { 0.34 } else { 0.28 });
			scene.stroke(
				&[gfx::Vec2::new(x0, c[1]), gfx::Vec2::new(end, c[1])],
				z,
				&gfx::Paint::Solid(color),
				None,
				false,
			);
		}
	}
	// Lanes: those running down one lane first, so lines turning between
	// lanes at the node's height cross over them.
	let straight = paint.segments.iter().filter(|s| s.from == s.to);
	let turning = paint.segments.iter().filter(|s| s.from != s.to);
	for seg in straight.chain(turning) {
		let (a, b) = (at(seg.from, seg.from_y), at(seg.to, seg.to_y));
		let mut points = if seg.to_y == Y::Mid {
			elbow(gfx::Vec2::from(b), gfx::Vec2::from(a), ELBOW_R * z)
		} else {
			elbow(gfx::Vec2::from(a), gfx::Vec2::from(b), ELBOW_R * z)
		};
		if let Some(c) = center {
			trim(&mut points, gfx::Vec2::from(c), clearance);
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
				scene.stroke(
					&[gfx::Vec2::new(a[0], y0), gfx::Vec2::new(a[0], y1)],
					1.5 * z,
					&color,
					Some(dash),
					false,
				);
			}
		}
	}
	// The node.
	if let (Some(n), Some(c)) = (node, center) {
		let color = lane_color(n.color, dark);
		match n.kind {
			NodeKind::Dot => disc(scene, gfx::Vec2::from(c), DOT_R * z, color),
			NodeKind::Merge => {
				let r = DOT_R * z;
				scene.ring(
					gfx::Rect::from_center_size(gfx::Vec2::from(c), gfx::Size::new(2.0 * r, 2.0 * r)),
					gfx::Radii::all(r),
					RING_W * z,
					&gfx::Paint::Solid(color),
				);
			},
			NodeKind::Avatar => {},
			NodeKind::Wip => {
				let dash = gfx::Dash { pattern: vec![2.4 * z, 1.9 * z], offset: 0.0 };
				circle(scene, gfx::Vec2::from(c), (WIP_R - 0.75) * z, 1.5 * z, color, Some(dash));
			},
		}
		if n.head && n.kind != NodeKind::Avatar {
			circle(scene, gfx::Vec2::from(c), (n.kind.rim() + 2.5) * z, z, color.fade(0.55), None);
		}
		// Not pushed yet: a solid hairline ring offset 2px (a dashed one
		// aliases at this size).
		if n.local && !n.head {
			circle(scene, gfx::Vec2::from(c), (n.kind.rim() + 2.0) * z, z, color.fade(0.45), None);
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
			checkout: false,
		}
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
			RefLabel { checkout: true, ..label(RefKind::Worktree, "agent", false, &[], false) },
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
			(ChipKind::Checkout, "agent"),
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
		let points = elbow(Vec2::new(0.0, 0.0), Vec2::new(40.0, 12.0), 6.0);
		assert_eq!(points.first(), Some(&Vec2::new(0.0, 0.0)));
		assert_eq!(points.last(), Some(&Vec2::new(40.0, 12.0)));
		assert!((points[1].x - 34.0).abs() < 1e-3 && points[1].y.abs() < 1e-3, "{points:?}");
		let turn = points[points.len() - 2];
		assert!((turn.x - 40.0).abs() < 1e-3 && (turn.y - 6.0).abs() < 1e-3, "{points:?}");
		// The corner is a quarter circle around (34, 6), and the line never
		// doubles back.
		for p in &points[1..points.len() - 1] {
			assert!(((p.x - 34.0).hypot(p.y - 6.0) - 6.0).abs() < 1e-3, "{p:?}");
		}
		assert!(
			points
				.array_windows()
				.all(|[a, b]| b.x >= a.x && b.y >= a.y)
		);
		// Right and up (a lane from the right ending in the node).
		let points = elbow(Vec2::new(0.0, 0.0), Vec2::new(18.0, -12.0), 6.0);
		assert!((points[1].x - 12.0).abs() < 1e-3, "{points:?}");
		assert!(
			points
				.array_windows()
				.all(|[a, b]| b.x >= a.x && b.y <= a.y)
		);
		// The corner shrinks to the room there is, with no repeated points.
		let tight = elbow(Vec2::new(0.0, 0.0), Vec2::new(4.0, 12.0), 6.0);
		assert_eq!(tight.first(), Some(&Vec2::new(0.0, 0.0)));
		assert!(tight.array_windows().all(|[a, b]| a != b), "{tight:?}");
		// One lane: a straight line.
		assert_eq!(elbow(Vec2::new(10.0, 0.0), Vec2::new(10.0, 14.0), 6.0), vec![
			Vec2::new(10.0, 0.0),
			Vec2::new(10.0, 14.0)
		]);
	}

	#[test]
	fn trim_stops_lines_at_the_rim() {
		let mut line = vec![Vec2::new(0.0, -14.0), Vec2::new(0.0, 0.0)];
		trim(&mut line, Vec2::new(0.0, 0.0), 4.0);
		assert_eq!(line.len(), 2);
		assert!((line[1].y + 4.0).abs() < 0.01, "{line:?}");
		let mut out = vec![Vec2::new(0.0, 0.0), Vec2::new(0.0, 14.0)];
		trim(&mut out, Vec2::new(0.0, 0.0), 4.0);
		assert!((out[0].y - 4.0).abs() < 0.01, "{out:?}");
		let mut turned = elbow(Vec2::new(0.0, 0.0), Vec2::new(40.0, -14.0), 6.0);
		trim(&mut turned, Vec2::new(0.0, 0.0), 10.0);
		let start = turned[0];
		assert!((start.x - 10.0).abs() < 0.01 && start.y.abs() < 0.01, "{start:?}");
		// Lines away from the node are untouched; a line inside vanishes.
		let mut away = vec![Vec2::new(20.0, -14.0), Vec2::new(20.0, 14.0)];
		trim(&mut away, Vec2::new(0.0, 0.0), 4.0);
		assert_eq!(away, vec![Vec2::new(20.0, -14.0), Vec2::new(20.0, 14.0)]);
		let mut inside = vec![Vec2::new(0.0, -1.0), Vec2::new(0.0, 1.0)];
		trim(&mut inside, Vec2::new(0.0, 0.0), 4.0);
		assert!(inside.is_empty());
	}

	#[test]
	fn dashed_connectors_run_from_each_wip_row_to_its_commit() {
		let wip = |lane: u8, target| Wip {
			linked: None,
			kind: WorktreeKind::Linked,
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
