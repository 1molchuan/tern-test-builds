//! The commit graph: search bar, resizable column header and the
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
//! states). Each commit row paints its own band of lanes from
//! [`crate::git::graph::Row`]: smooth curves with vertical tangents
//! between lanes, dots, hollow merge rings, avatars at the start of an
//! author's run, an accent halo on `HEAD` and a dashed ring on unpushed
//! commits.

use std::{cell::Cell, ops::Range, path::PathBuf, rc::Rc};

use rustc_hash::{FxHashMap, FxHashSet};
use stencil_color::{Rgb8, Rgba};
use stencil_icons::Icon;
use stencil_kit::{MenuItem, Theme};
use stencil_ui::{Event, EventKind, Key, NodeId, PaintCx, PointerButton, ScrollBehavior, gfx, ui};

use super::{Kraken, avatar, fmt, menus, menus::RefTarget, refdrag};
use crate::{
	git::{
		graph::{Segment, Y},
		model::{Commit, RefKind, RefLabel, Snapshot, short},
		ops::Op,
	},
	session::repo::Selection,
};

/// Row height (px).
const ROW_H: f32 = 28.0;
/// Rows rendered above and below the visible window.
const OVERSCAN: usize = 8;
/// Horizontal distance between lanes (px).
const LANE_W: f32 = 20.0;
/// Padding left and right of the lanes (px).
const LANE_PAD: f32 = 8.0;
/// The widest the lanes column sizes itself (px); dragging goes further.
const AUTO_LANES_MAX: f32 = 320.0;
/// Lane line width (px).
const LINE_W: f32 = 2.0;
/// Commit dot radius (px).
const DOT_R: f32 = 4.5;
/// Lane avatar radius (px; the `.kg-av` disc is twice this).
const AVATAR_R: f32 = 10.0;
/// Working-tree node radius (px).
const WIP_R: f32 = 5.0;
/// Dash pattern of working-tree connectors (a period dividing [`ROW_H`]
/// keeps the dashes continuous across rows).
const DASH: [f32; 2] = [3.0, 2.6];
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

/// Lane colours in the light theme (`--lane-N` in `shell.css`).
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
/// Lane colours in the dark theme.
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

/// Lane colour `i` (cycling the palette) for the light or dark theme, as
/// the lane painter and the `--lane-N` custom properties use it.
pub fn lane_color(i: u8, dark: bool) -> Rgba {
	let palette = if dark { &LANES_DARK } else { &LANES_LIGHT };
	palette[usize::from(i) % palette.len()].into()
}

/// The mounted graph.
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
	/// The lane painters draw dark-theme colours.
	dark:     Rc<Cell<bool>>,
	/// Applied column widths and visibility.
	cols:     Option<Cols>,
	/// The footer shown.
	foot_is:  Option<Foot>,
	/// Search was open at the last sync.
	search:   bool,
	/// A column grip being dragged.
	resize:   Option<Resize>,
	/// Scroll offsets of repositories switched away from.
	scrolls:  FxHashMap<PathBuf, f32>,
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
	/// [`Repo::history`](crate::session::repo::Repo::history) the rows were
	/// built from.
	history: u64,
	/// Its repository.
	root:    PathBuf,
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
	/// That lane's colour.
	color:     u8,
	/// The commit row it connects to, when loaded.
	target:    Option<usize>,
}

impl Wip {
	/// Whether `other` sits where this row does (same worktree, lane,
	/// colour and target): the connectors crossing commit rows are the same.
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
	/// Width at press.
	w0:  f32,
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
		let text = self.name.chars().count() as f32 * 6.3;
		let badge = match self.kind {
			ChipKind::Local if !self.remotes.is_empty() => {
				17.0 + if self.remotes.len() > 1 { 8.0 } else { 0.0 }
			},
			ChipKind::Remote if self.remotes.len() > 1 => 14.0,
			_ => 0.0,
		};
		28.0 + text + badge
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
/// scrolled to `top`: `None` when fully visible; far rows centre and jump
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

// ------------------------------------------------------------------- mount

/// Mounts the search bar, header, scroller and footer.
pub fn mount(app: &mut Kraken) {
	let host = app.regions.graph;
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="kg">
			<div class="kg-search">
				<i:search/>
				<input ref=input placeholder="Search commits by message, author or SHA" autocomplete="off" spellcheck="false"
					on:input={|app: &mut Kraken, ev| {
						let q = app.ui.input_value(ev.target).to_owned();
						app.session.with_repo(|repo, _| repo.set_search(&q));
						app.render();
					}}
					on:keydown={search_key}/>
				<span ref=count class="kg-count"/>
				<button class="icon-btn" title="Previous match  ⇧⏎" aria-label="Previous match"
					on:click={|app: &mut Kraken, _| step_search(app, -1)}><i:chev-up/></button>
				<button class="icon-btn" title="Next match  ⏎" aria-label="Next match"
					on:click={|app: &mut Kraken, _| step_search(app, 1)}><i:chev/></button>
				<button class="icon-btn" title="Close  esc" aria-label="Close search"
					on:click={|app: &mut Kraken, _| close_search(app)}><i:x/></button>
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
			<div ref=scroller class="kg-scroll">
				<div ref=spacer class="kg-spacer">
					<div ref=foot class="kg-foot"/>
				</div>
			</div>
		</div>
	);
	for (grip, col) in [(r.g_refs, Col::Refs), (r.g_lanes, Col::Lanes), (r.g_msg, Col::Msg)] {
		ui.on(grip, EventKind::PointerDown, move |app: &mut Kraken, ev: &mut Event| {
			grip_down(app, ev, col);
		});
		ui.on(grip, EventKind::PointerMove, grip_move);
		ui.on(grip, EventKind::PointerUp, grip_up);
		ui.on(grip, EventKind::DblClick, move |app: &mut Kraken, ev: &mut Event| {
			ev.stop();
			reset_col(app, col);
		});
	}
	let scroller = r.scroller;
	ui.on(scroller, EventKind::Scroll, |app: &mut Kraken, _| on_scroll(app));
	app.graph.root = r.root;
	app.graph.input = r.input;
	app.graph.count = r.count;
	app.graph.track = r.track;
	app.graph.scroller = r.scroller;
	app.graph.spacer = r.spacer;
	app.graph.foot = r.foot;
}

/// Mounts one pooled row with its handlers, hidden (`off`) until it shows
/// an item.
fn mount_slot(app: &mut Kraken, index: usize) -> Slot {
	let spacer = app.graph.spacer;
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
	ui.on(r.root, EventKind::Click, move |app: &mut Kraken, ev: &mut Event| {
		row_click(app, index, ev);
	});
	ui.on(r.root, EventKind::PointerDown, move |app: &mut Kraken, ev: &mut Event| {
		if ev.button == PointerButton::Secondary
			|| (ev.button == PointerButton::Primary && ev.mods.ctrl)
		{
			row_menu(app, index, ev.x, ev.y);
			ev.prevent();
			ev.stop();
		} else if ev.button == PointerButton::Primary {
			row_press(app, index);
		}
	});
	ui.on(r.root, EventKind::ForceClick, move |app: &mut Kraken, ev: &mut Event| {
		row_peek(app, index, ev);
	});
	Slot {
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
	}
}

// -------------------------------------------------------------------- sync

/// Syncs the graph with the active repository.
pub fn sync(app: &mut Kraken) {
	sync_search(app);
	sync_cols(app);
	sync_model(app);
	reveal(app);
	refresh(app);
}

/// Refills the window when the viewport height changed (window resize);
/// cheap to call every frame.
pub fn tick(app: &mut Kraken) {
	if (app.ui.viewport[1] - app.graph.viewport).abs() > 0.5 && app.graph.model.is_some() {
		refresh(app);
	}
}

/// Repaints lanes after a theme switch.
pub fn theme_changed(app: &mut Kraken) {
	app.graph.dark.set(app.theme == Theme::Dark);
	for slot in &app.graph.slots {
		app.ui.mark_paint(slot.lanes);
	}
}

/// Focuses the graph search field.
pub fn focus_search(app: &mut Kraken) {
	let input = app.graph.input;
	app.ui.focus(input);
}

/// Shows the search bar while search is open; fills the field when it
/// opens and keeps the count current.
fn sync_search(app: &mut Kraken) {
	let search = app.session.repo().and_then(|r| r.search.as_ref());
	let open = search.is_some();
	let query = search.map(|s| s.query.clone()).unwrap_or_default();
	let count = match search {
		Some(s) if s.query.trim().is_empty() => String::new(),
		Some(s) if s.hits.is_empty() => String::from("No matches"),
		Some(s) => format!("{} of {}", s.cur + 1, s.hits.len()),
		None => String::new(),
	};
	let g = &mut app.graph;
	if open && !g.search {
		app.ui.set_input_value(g.input, &query);
	}
	g.search = open;
	app.ui.toggle_class(g.root, "searching", open);
	app.ui.toggle_class(g.count, "none", count == "No matches");
	app.ui.set_text(g.count, &count);
}

/// The column widths the settings and lane count ask for.
fn cols(app: &Kraken) -> Cols {
	let s = &app.session.settings;
	let lanes = app.session.repo().map_or(1, |r| r.snap.layout.width.max(1));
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

/// Applies column widths and visibility as custom properties and classes.
fn sync_cols(app: &mut Kraken) {
	let next = cols(app);
	if app.graph.cols == Some(next) {
		return;
	}
	let root = app.graph.root;
	let ui = &mut app.ui;
	ui.set_style_prop(root, "--kg-refs", &format!("{}px", next.refs));
	ui.set_style_prop(root, "--kg-lanes", &format!("{}px", next.lanes));
	ui.set_style_prop(root, "--kg-msg", &format!("{}px", next.msg));
	ui.set_style_prop(root, "--kg-min", &format!("{}px", next.total()));
	ui.toggle_class(root, "no-author", !next.author);
	ui.toggle_class(root, "no-date", !next.date);
	ui.toggle_class(root, "no-sha", !next.sha);
	let refilled = app.graph.cols.is_some_and(|c| c.refs != next.refs);
	app.graph.cols = Some(next);
	if refilled {
		// Chip overflow depends on the Branch/Tag width.
		app.graph.epoch += 1;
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
		let conflicted =
			|c: Option<crate::git::model::Change>| c == Some(crate::git::model::Change::Conflicted);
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

/// Rebuilds the model when the snapshot or the working-tree rows changed:
/// spacer height, footer, and (on a repository switch) the scroll offset.
fn sync_model(app: &mut Kraken) {
	let Some(repo) = app.session.repo() else {
		if app.graph.model.take().is_some() {
			app.graph.epoch += 1;
			set_foot(app, Foot::None, 0);
			refresh(app);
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
	let root = repo.root.clone();
	let history = repo.history();
	let placed = app.graph.model.as_ref().is_some_and(|m| {
		m.history == history
			&& m.root == root
			&& m.wips.len() == next_wips.len()
			&& m.wips.iter().zip(&next_wips).all(|(a, b)| a.placed_like(b))
	});
	set_foot(app, foot, items);
	if placed {
		if let Some(model) = &mut app.graph.model
			&& model.wips != next_wips
		{
			model.wips = next_wips;
			app.graph.labels += 1;
		}
		return;
	}
	let previous = app.graph.model.as_ref().map(|m| m.root.clone());
	app.graph.model = Some(Model { history, root: root.clone(), wips: next_wips });
	app.graph.epoch += 1;
	if previous.as_ref() != Some(&root) {
		let scroller = app.graph.scroller;
		if let Some(previous) = previous {
			let top = app.ui.node(scroller).scroll[1];
			app.graph.scrolls.insert(previous, top);
		}
		let top = app.graph.scrolls.get(&root).copied().unwrap_or(0.0);
		app.ui
			.scroll_to(scroller, 0.0, top, ScrollBehavior::Instant);
	}
}

/// Positions the footer after `items` rows, sizes the spacer and rebuilds
/// the footer when its kind changed.
fn set_foot(app: &mut Kraken, foot: Foot, items: usize) {
	let (spacer, node) = (app.graph.spacer, app.graph.foot);
	let top = px(items) * ROW_H;
	app.ui
		.set_style_prop(spacer, "height", &format!("{}px", top + foot.height()));
	app.ui.set_style_prop(node, "top", &format!("{top}px"));
	app.ui
		.set_style_prop(node, "height", &format!("{}px", foot.height()));
	if app.graph.foot_is.as_ref() == Some(&foot) {
		return;
	}
	let ui = &mut app.ui;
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
				let dot = LANE_PAD + LANE_W / 2.0 - 4.0;
				let r = ui!(ui, node =>
					<div class="kg-sk">
						<span class="sk-refs"><span class="sk-bar" style={format!("width:{}px", widths[0])}/></span>
						<span class="sk-lane"><span class="sk-dot" style={format!("left:{dot}px")}/></span>
						<span class="sk-msg"><span class="sk-bar" style={format!("width:{}px", widths[1])}/></span>
						<span class="sk-bar sk-end" style={format!("width:{}px", widths[2])}/>
					</div>
				);
				ui.set_style_prop(r.root, "animation-delay", &format!("{}ms", i * 70));
			}
		},
		Foot::Empty { dirty } => {
			ui.add_class(node, "empty");
			let r = ui!(ui, node =>
				<div class="kg-empty">
					<div class="kg-empty-mark"><i:commit/></div>
					<div class="kg-empty-t">"No commits yet"</div>
					<div class="kg-empty-s">"Stage files and write a message to make the first commit."</div>
					<button ref=go class="btn sm accent" on:click={|app: &mut Kraken, _| {
						app.session.with_repo(|repo, _| repo.select_wip());
						app.render();
					}}><i:diff/>"Review changes"</button>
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
				<button class="btn sm kg-more" on:click={|app: &mut Kraken, _| {
					app.session.with_repo(|repo, _| repo.load_more());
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
	app.graph.foot_is = Some(foot);
}

/// Scrolls a row the session asked to reveal into view.
fn reveal(app: &mut Kraken) {
	let Some(row) = app.session.repo_mut().and_then(|r| r.reveal.take()) else {
		return;
	};
	let wips = app.graph.model.as_ref().map_or(0, |m| m.wips.len());
	let scroller = app.graph.scroller;
	let height = app.ui.rect(scroller).h;
	let top = app.ui.node(scroller).scroll[1];
	let left = app.ui.node(scroller).scroll[0];
	if let Some((to, smooth)) = reveal_target(px(wips + row) * ROW_H, top, height) {
		let behavior = if smooth {
			ScrollBehavior::Smooth
		} else {
			ScrollBehavior::Instant
		};
		app.ui.scroll_to(scroller, left, to, behavior);
	}
}

/// Follows a scroll: refills the window, slides the header, pages in
/// older history near the end.
fn on_scroll(app: &mut Kraken) {
	let [left, top] = app.ui.node(app.graph.scroller).scroll;
	app.ui
		.set_style_prop(app.graph.track, "transform", &format!("translateX({}px)", -left));
	app.ui.toggle_class(app.graph.root, "scrolled", top > 1.0);
	refresh(app);
	let Some(repo) = app.session.repo() else {
		return;
	};
	let wips = app.graph.model.as_ref().map_or(0, |m| m.wips.len());
	let total = wips + repo.snap.commits.len();
	let end = window(top, app.ui.viewport[1], total).end;
	let near = end + PAGE_AHEAD >= total;
	if near && app.session.settings.lazy_load_commits && repo.snap.has_more && !repo.loading_more() {
		app.session.with_repo(|repo, _| repo.load_more());
		app.render();
	}
}

/// Fills the pooled rows for the visible window and updates their state
/// classes.
fn refresh(app: &mut Kraken) {
	let Some(repo) = app.session.repo() else {
		for slot in &mut app.graph.slots {
			if slot.on {
				app.ui.toggle_class(slot.root, "off", true);
				slot.on = false;
			}
		}
		return;
	};
	let snap = Rc::clone(&repo.snap);
	let wips = app
		.graph
		.model
		.as_ref()
		.map(|m| m.wips.clone())
		.unwrap_or_default();
	let total = wips.len() + snap.commits.len();
	let height = app.ui.viewport[1];
	app.graph.viewport = height;
	let top = app.ui.node(app.graph.scroller).scroll[1];
	let range = window(top, height, total);
	let want = window(0.0, height, usize::MAX).len() + 2;
	while app.graph.slots.len() < want {
		let slot = mount_slot(app, app.graph.slots.len());
		app.graph.slots.push(slot);
	}
	let pool = app.graph.slots.len();
	let epoch = app.graph.epoch;
	let labels = app.graph.labels;
	let mut used = vec![false; pool];
	for item in range {
		let s = item % pool;
		used[s] = true;
		let key = (epoch, if item < wips.len() { labels } else { 0 }, item);
		if app.graph.slots[s].shown != Some(key) {
			fill(app, s, item, &snap, &wips);
			app.graph.slots[s].shown = Some(key);
		}
		if !app.graph.slots[s].on {
			app.ui.toggle_class(app.graph.slots[s].root, "off", false);
			app.graph.slots[s].on = true;
		}
	}
	for (s, used) in used.into_iter().enumerate() {
		let slot = &mut app.graph.slots[s];
		if !used && slot.on {
			app.ui.toggle_class(slot.root, "off", true);
			slot.on = false;
		}
	}
	sync_states(app, &snap, wips.len());
}

/// Toggles `.sel`, `.hit` and `.cur` on the displayed rows.
fn sync_states(app: &mut Kraken, snap: &Snapshot, wips: usize) {
	let Some(repo) = app.session.repo() else {
		return;
	};
	let (ids, wip): (FxHashSet<&str>, bool) = match &repo.sel {
		Selection::Commits { ids, .. } => (ids.iter().map(String::as_str).collect(), false),
		Selection::Wip => (FxHashSet::default(), true),
		Selection::None => (FxHashSet::default(), false),
	};
	let (hits, cur): (&[usize], Option<usize>) = repo
		.search
		.as_ref()
		.map_or((&[], None), |s| (s.hits.as_slice(), s.hits.get(s.cur).copied()));
	for slot in &mut app.graph.slots {
		let Some((_, _, item)) = slot.shown.filter(|_| slot.on) else {
			continue;
		};
		let state = if item < wips {
			let main = app
				.graph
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
			app.ui.toggle_class(slot.root, "sel", state.sel);
			app.ui.toggle_class(slot.root, "hit", state.hit);
			app.ui.toggle_class(slot.root, "cur", state.cur);
			slot.state = state;
		}
	}
}

// -------------------------------------------------------------------- rows

/// Fills slot `s` with item `item` (a working-tree row or a commit).
fn fill(app: &mut Kraken, s: usize, item: usize, snap: &Snapshot, wips: &[Wip]) {
	let slot = app.graph.slots[s];
	let ui = &mut app.ui;
	ui.set_style_prop(slot.root, "top", &format!("{}px", px(item) * ROW_H));
	for cell in [slot.refs, slot.lanes, slot.msg, slot.author] {
		ui.clear_children(cell);
	}
	ui.set_text(slot.date, "");
	ui.set_text(slot.sha, "");
	ui.remove_attr(slot.date, "title");
	ui.remove_attr(slot.root, "title");
	let links = links(wips, item);
	if let Some(wip) = wips.get(item) {
		fill_wip(app, slot, wip, links);
	} else if let Some(commit) = snap.commits.get(item - wips.len()) {
		fill_commit(app, slot, snap, item - wips.len(), commit, links);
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

/// Fills a working-tree row.
fn fill_wip(app: &mut Kraken, slot: Slot, wip: &Wip, links: Vec<Dashed>) {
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
	set_painter(app, slot.lanes, paint);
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

/// Fills a commit row.
fn fill_commit(
	app: &mut Kraken,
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
		mount_chips(app, slot.refs, &chips, color, &commit.id);
	}
	// Lanes.
	let paint = RowPaint {
		segments: layout.map(|l| l.segments.clone()).unwrap_or_default(),
		node:     Some(Node { lane, color, kind, head, local: commit.local }),
		dashed:   links,
		refs:     !chips.is_empty(),
	};
	set_painter(app, slot.lanes, paint);
	if avatar {
		let av =
			avatar::mount(app, slot.lanes, &commit.author, &commit.email, &format!("kg-av l{color}"));
		let x = lane_x(lane) - AVATAR_R;
		app.ui.set_style_prop(av, "left", &format!("{x}px"));
		app.ui.toggle_class(av, "head", head);
	}
	// Message, author, date, SHA.
	let ui = &mut app.ui;
	ui!(ui, slot.msg => <span class="kg-subj">{commit.subject.clone()}</span>);
	if !commit.summary.is_empty() {
		ui!(ui, slot.msg => <span class="kg-sum">{commit.summary.clone()}</span>);
	}
	if app.session.settings.show_commit_author {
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

/// Mounts `chips` into the Branch/Tag cell `cell`, collapsing what does not
/// fit into a `+N` chip.
fn mount_chips(app: &mut Kraken, cell: NodeId, chips: &[Chip], color: u8, id: &str) {
	let avail = app.graph.cols.map_or(REFS_DEFAULT, |c| c.refs) - REFS_PAD;
	let widths: Vec<f32> = chips.iter().map(Chip::width).collect();
	let shown = fit_chips(&widths, avail, CHIP_GAP, MORE_W);
	let ui = &mut app.ui;
	let wrap = ui!(ui, cell => <div class="kg-chips"/>).root;
	for chip in &chips[..shown] {
		let el = mount_chip_el(app, wrap, chip, color);
		wire_chip(app, el, chip, id);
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
		let id = id.to_owned();
		ui.on(more, EventKind::Click, move |app: &mut Kraken, ev: &mut Event| {
			ev.stop();
			more_menu(app, ev.current, &hidden, &id);
		});
	}
	// The faint line from the chips to the node (continued by the painter).
	let link = ui!(ui, cell => <span class="kg-link"/>).root;
	ui.add_class(link, &format!("l{color}"));
}

/// Creates one chip element (icon, name, remote badge) under `parent`.
fn mount_chip_el(app: &mut Kraken, parent: NodeId, chip: &Chip, color: u8) -> NodeId {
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
/// drag for a chip on commit `id`.
fn wire_chip(app: &mut Kraken, el: NodeId, chip: &Chip, id: &str) {
	match chip.kind {
		ChipKind::Local | ChipKind::Remote => {
			refdrag::attach(app, el, &RefTarget { name: chip.target(), tag: false });
		},
		ChipKind::Tag => refdrag::attach(app, el, &RefTarget { name: chip.name.clone(), tag: true }),
		ChipKind::Worktree | ChipKind::Detached => {},
	}
	let ui = &mut app.ui;
	let target = id.to_owned();
	ui.on(el, EventKind::Click, move |app: &mut Kraken, ev: &mut Event| {
		ev.stop();
		if refdrag::swallow_click(app) {
			return;
		}
		let target = target.clone();
		app.session.with_repo(|repo, _| {
			repo.close_file();
			repo.jump(&target);
		});
		app.render();
	});
	let c = chip.clone();
	ui.on(el, EventKind::DblClick, move |app: &mut Kraken, ev: &mut Event| {
		ev.stop();
		chip_open(app, &c);
	});
	let c = chip.clone();
	ui.on(el, EventKind::PointerDown, move |app: &mut Kraken, ev: &mut Event| {
		if ev.button == PointerButton::Secondary
			|| (ev.button == PointerButton::Primary && ev.mods.ctrl)
		{
			ev.prevent();
			ev.stop();
			chip_menu(app, &c, ev.x, ev.y);
		}
	});
}

/// Double-click on a chip: checks the ref out (tags detached) or opens the
/// worktree.
fn chip_open(app: &mut Kraken, chip: &Chip) {
	let op = match chip.kind {
		ChipKind::Local if chip.head => return,
		ChipKind::Local | ChipKind::Remote => Op::Checkout(chip.target()),
		ChipKind::Tag => Op::CheckoutDetached(chip.name.clone()),
		ChipKind::Worktree => {
			if let Some(path) = worktree_path(app, &chip.name) {
				super::welcome::open_path(app, &path);
			}
			return;
		},
		ChipKind::Detached => return,
	};
	app.session.run(op);
	app.render();
}

/// The root of linked worktree `name`.
fn worktree_path(app: &Kraken, name: &str) -> Option<PathBuf> {
	app.session.repo().and_then(|r| {
		r.snap
			.worktrees
			.iter()
			.find(|w| w.name == name)
			.map(|w| w.path.clone())
	})
}

/// Right-click on a chip: the ref's menu.
fn chip_menu(app: &mut Kraken, chip: &Chip, x: f32, y: f32) {
	match chip.kind {
		ChipKind::Local => menus::branch(app, &chip.name, None, x, y),
		ChipKind::Remote => {
			let remote = chip.remotes.first().cloned().unwrap_or_default();
			menus::branch(app, &chip.name, Some(&remote), x, y);
		},
		ChipKind::Tag => menus::tag(app, &chip.name, x, y),
		ChipKind::Worktree => {
			let Some(path) = worktree_path(app, &chip.name) else {
				return;
			};
			let open = path.clone();
			let items = vec![
				MenuItem::new("Open worktree")
					.lead(Icon::Open)
					.on_click(move |app: &mut Kraken| {
						super::welcome::open_path(app, &open);
					}),
				MenuItem::new("Copy path")
					.lead(Icon::Copy)
					.on_click(move |app: &mut Kraken| {
						menus::copy(app, &path.display().to_string());
					}),
			];
			menus::open_at(app, x, y, items);
		},
		ChipKind::Detached => {},
	}
}

/// The `+N` chip's menu: every hidden ref, each opening its own menu.
fn more_menu(app: &mut Kraken, anchor: NodeId, hidden: &[Chip], id: &str) {
	let r = app.ui.rect(anchor);
	let (x, y) = (r.x, r.y + r.h + 6.0);
	let mut items: Vec<MenuItem<Kraken>> = hidden
		.iter()
		.map(|chip| {
			let c = chip.clone();
			MenuItem::new(chip.target())
				.lead(chip.icon())
				.on_click(move |app: &mut Kraken| {
					chip_menu(app, &c, x, y);
				})
		})
		.collect();
	items.push(MenuItem::separator());
	let id = id.to_owned();
	items.push(
		MenuItem::new("Commit actions…")
			.lead(Icon::Commit)
			.on_click(move |app: &mut Kraken| {
				menus::commit(app, &id, x, y);
			}),
	);
	menus::open_at(app, x, y, items);
}

/// A click on pooled row `slot`: selects its commit (Shift extends, ⌘
/// toggles) or the working tree / opens a linked worktree.
fn row_click(app: &mut Kraken, slot: usize, ev: &Event) {
	if refdrag::swallow_click(app) {
		return;
	}
	let Some((_, _, item)) = app.graph.slots.get(slot).and_then(|s| s.shown) else {
		return;
	};
	match target(app, item) {
		Some(Target::Commit(id)) => {
			let (extend, toggle) = (ev.mods.shift, ev.mods.meta);
			app.session
				.with_repo(|repo, _| repo.select_commit(&id, extend, toggle));
			app.render();
		},
		Some(Target::Wip(None)) => {
			app.session.with_repo(|repo, _| repo.select_wip());
			app.render();
		},
		Some(Target::Wip(Some(path))) => super::welcome::open_path(app, &path),
		None => {},
	}
}

/// A primary press on pooled row `slot`: the main working tree selects on
/// press, like a native list row, so the refill a status refresh brings
/// (its counts change while files are edited, and every time the window
/// regains focus) cannot take the release's click away. Commit rows select
/// on click (Shift / ⌘ extend there).
fn row_press(app: &mut Kraken, slot: usize) {
	let Some((_, _, item)) = app.graph.slots.get(slot).and_then(|s| s.shown) else {
		return;
	};
	if matches!(target(app, item), Some(Target::Wip(None))) {
		app.session.with_repo(|repo, _| repo.select_wip());
		app.render();
	}
}

/// Right-click on pooled row `slot`: selects an unselected commit and
/// opens its menu.
fn row_menu(app: &mut Kraken, slot: usize, x: f32, y: f32) {
	let Some((_, _, item)) = app.graph.slots.get(slot).and_then(|s| s.shown) else {
		return;
	};
	match target(app, item) {
		Some(Target::Commit(id)) => {
			let selected = app.session.repo().is_some_and(|r| r.sel.contains(&id));
			if !selected {
				app.session
					.with_repo(|repo, _| repo.select_commit(&id, false, false));
				app.render();
			}
			menus::commit(app, &id, x, y);
		},
		Some(Target::Wip(None)) => {
			app.session.with_repo(|repo, _| repo.select_wip());
			app.render();
		},
		Some(Target::Wip(Some(_))) | None => {},
	}
}

/// Force click on pooled row `slot` (or a ref chip on it): peeks at its
/// commit; the release then does not click.
fn row_peek(app: &mut Kraken, slot: usize, ev: &mut Event) {
	let Some(s) = app.graph.slots.get(slot).copied() else {
		return;
	};
	let Some((_, _, item)) = s.shown else {
		return;
	};
	if let Some(Target::Commit(id)) = target(app, item)
		&& super::peek::open(app, &id, s.root, ev.x)
	{
		ev.prevent();
		ev.stop();
	}
}

/// The displayed graph row of commit `id`, if it is in the window.
pub fn row_of(app: &Kraken, id: &str) -> Option<NodeId> {
	app.graph.slots.iter().filter(|s| s.on).find_map(|s| {
		let (_, _, item) = s.shown?;
		matches!(target(app, item), Some(Target::Commit(c)) if c == id).then_some(s.root)
	})
}

/// What an item row stands for.
enum Target {
	/// A commit id.
	Commit(String),
	/// A working tree (`Some` root for a linked one).
	Wip(Option<PathBuf>),
}

/// What item row `item` stands for.
fn target(app: &Kraken, item: usize) -> Option<Target> {
	let model = app.graph.model.as_ref()?;
	if let Some(wip) = model.wips.get(item) {
		return Some(Target::Wip(wip.linked.clone()));
	}
	let repo = app.session.repo()?;
	repo
		.snap
		.commits
		.get(item - model.wips.len())
		.map(|c| Target::Commit(c.id.clone()))
}

// ------------------------------------------------------------------ search

/// Keys in the search field: Enter / ↓ next, ⇧Enter / ↑ previous, Esc
/// closes.
fn search_key(app: &mut Kraken, ev: &mut Event) {
	let delta = match (&ev.key, ev.mods.shift) {
		(Some(Key::Enter), false) | (Some(Key::Down), _) => 1,
		(Some(Key::Enter), true) | (Some(Key::Up), _) => -1,
		(Some(Key::Escape), _) => {
			close_search(app);
			ev.stop();
			ev.prevent();
			return;
		},
		_ => return,
	};
	ev.stop();
	ev.prevent();
	step_search(app, delta);
}

/// Moves to the next or previous hit.
fn step_search(app: &mut Kraken, delta: isize) {
	app.session.with_repo(|repo, _| repo.search_step(delta));
	app.render();
}

/// Closes search and returns focus to the page.
fn close_search(app: &mut Kraken) {
	app.session.with_repo(|repo, _| repo.close_search());
	if app.ui.focused() == Some(app.graph.input) {
		app.ui.blur();
	}
	app.render();
}

// ----------------------------------------------------------------- columns

/// Starts dragging a column grip.
fn grip_down(app: &mut Kraken, ev: &mut Event, col: Col) {
	if ev.button != PointerButton::Primary {
		return;
	}
	// The rendered width: the message may be narrower than its setting.
	let Some(cell) = app.ui.closest(ev.current, ".kg-h") else {
		return;
	};
	let w0 = app.ui.rect(cell).w.round();
	app.graph.resize = Some(Resize { col, x0: ev.x, w0 });
	app.ui.set_pointer_capture(ev.current);
	app.ui.add_class(ev.current, "dragging");
	app.ui.add_class(app.graph.root, "resizing");
	ev.prevent();
	ev.stop();
}

/// Resizes the column under a held grip.
fn grip_move(app: &mut Kraken, ev: &mut Event) {
	let Some(r) = app.graph.resize else {
		return;
	};
	let w = (r.w0 + ev.x - r.x0).round();
	let s = &mut app.session.settings;
	match r.col {
		Col::Refs => s.ref_column_width = w.max(REFS_MIN),
		Col::Lanes => s.graph_column_width = Some(w.max(LANES_MIN)),
		Col::Msg => s.message_column_width = w.max(MSG_MIN),
	}
	sync_cols(app);
	refresh(app);
}

/// Ends a grip drag and persists the widths.
fn grip_up(app: &mut Kraken, ev: &mut Event) {
	if app.graph.resize.take().is_none() {
		return;
	}
	app.ui.remove_class(ev.current, "dragging");
	app.ui.remove_class(app.graph.root, "resizing");
	app.session.save_settings();
	app.render();
}

/// Double-click on a grip: back to the default width (lanes: fit).
fn reset_col(app: &mut Kraken, col: Col) {
	let s = &mut app.session.settings;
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
	/// Its colour index.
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
	/// How far lines stop short of the node centre.
	const fn clearance(self) -> f32 {
		match self {
			Self::Dot => 0.0,
			Self::Merge => DOT_R,
			Self::Avatar => AVATAR_R,
			Self::Wip => WIP_R,
		}
	}
}

/// A dashed working-tree connector within one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Dashed {
	/// Its lane.
	lane:  u16,
	/// Its colour index.
	color: u8,
	/// Start height.
	from:  Y,
	/// End height.
	to:    Y,
}

/// The x of `lane`'s centre within the lanes cell.
fn lane_x(lane: u16) -> f32 {
	LANE_PAD + LANE_W * f32::from(lane) + LANE_W / 2.0
}

/// Installs a lane painter drawing `paint` on `cell`.
fn set_painter(app: &mut Kraken, cell: NodeId, paint: RowPaint) {
	let dark = Rc::clone(&app.graph.dark);
	app.ui.set_painter(
		cell,
		Some(Rc::new(move |cx: &mut PaintCx<'_>| paint_row(cx, &paint, dark.get()))),
	);
}

/// The y of height `y` in a row band starting at `top` (edges overlap the
/// neighbours by half a pixel so bands join without seams).
fn band_y(y: Y, top: f32) -> f32 {
	match y {
		Y::Top => top - 0.5,
		Y::Mid => top + ROW_H / 2.0,
		Y::Bottom => top + ROW_H + 0.5,
	}
}

/// Points from `a` to `b`: a straight line on one lane, else a cubic curve
/// leaving and entering vertically.
fn curve(a: [f32; 2], b: [f32; 2]) -> Vec<[f32; 2]> {
	if (a[0] - b[0]).abs() < 0.01 {
		return vec![a, b];
	}
	let steps: u8 = 18;
	let my = f32::midpoint(a[1], b[1]);
	let (p1, p2) = ([a[0], my], [b[0], my]);
	(0..=steps)
		.map(|i| {
			let t = f32::from(i) / f32::from(steps);
			let u = 1.0 - t;
			let (w0, w1, w2, w3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
			[
				w0 * a[0] + w1 * p1[0] + w2 * p2[0] + w3 * b[0],
				w0 * a[1] + w1 * p1[1] + w2 * p2[1] + w3 * b[1],
			]
		})
		.collect()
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

/// A circle outline (`dash` for dashed) of radius `r` (stroke centred on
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

/// Paints one row band of lanes.
fn paint_row(cx: &mut PaintCx<'_>, paint: &RowPaint, dark: bool) {
	let rect = cx.content;
	let (x0, top) = (rect.x, rect.y);
	let at = |lane: u16, y: Y| [x0 + lane_x(lane), band_y(y, top)];
	let accent = Rgba::from(if dark { ACCENT_DARK } else { ACCENT_LIGHT });
	let scene = &mut *cx.scene;
	scene.push_clip(gfx::Rect::new(rect.x, rect.y - 1.0, rect.w, rect.h + 2.0), gfx::Radii::ZERO);
	let node = paint.node;
	let center = node.map(|n| at(n.lane, Y::Mid));
	let clearance = node.map_or(0.0, |n| n.kind.clearance());
	// Accent halo behind the checked-out commit.
	if let (Some(n), Some(c)) = (node, center)
		&& n.head
	{
		let r = if n.kind == NodeKind::Avatar {
			AVATAR_R + 4.5
		} else {
			DOT_R + 4.5
		};
		disc(scene, c, r, accent.fade(if dark { 0.26 } else { 0.16 }));
	}
	// Faint connector from the chips to the node.
	if let (true, Some(n), Some(c)) = (paint.refs, node, center) {
		let end = c[0] - n.kind.clearance().max(DOT_R) - 3.0;
		if end > x0 + 2.0 {
			let color = lane_color(n.color, dark).fade(if dark { 0.34 } else { 0.28 });
			scene.stroke(&[[x0, c[1]], [end, c[1]]], 1.0, &gfx::Paint::Solid(color), None, false);
		}
	}
	// Lanes.
	for seg in &paint.segments {
		let mut points = curve(at(seg.from, seg.from_y), at(seg.to, seg.to_y));
		if let Some(c) = center {
			trim(&mut points, c, clearance);
		}
		if points.len() >= 2 {
			scene.stroke(&points, LINE_W, &gfx::Paint::Solid(lane_color(seg.color, dark)), None, true);
		}
	}
	// Working-tree connectors.
	for d in &paint.dashed {
		let (a, b) = (at(d.lane, d.from), at(d.lane, d.to));
		let mut points = vec![a, b];
		if let Some(c) = center.filter(|c| (c[0] - a[0]).abs() < 0.01) {
			trim(&mut points, c, clearance.max(WIP_R) + 1.0);
		}
		if points.len() >= 2 {
			let period = DASH[0] + DASH[1];
			let dash =
				gfx::Dash { pattern: DASH.to_vec(), offset: (points[0][1] - top).rem_euclid(period) };
			let color = lane_color(d.color, dark).fade(0.8);
			scene.stroke(&points, 1.5, &gfx::Paint::Solid(color), Some(dash), false);
		}
	}
	// The node.
	if let (Some(n), Some(c)) = (node, center) {
		let color = lane_color(n.color, dark);
		match n.kind {
			NodeKind::Dot => disc(scene, c, DOT_R, color),
			NodeKind::Merge => {
				let r = DOT_R;
				scene.ring(
					gfx::Rect::new(c[0] - r, c[1] - r, 2.0 * r, 2.0 * r),
					gfx::Radii::all(r),
					2.0,
					&gfx::Paint::Solid(color),
				);
			},
			NodeKind::Avatar => {},
			NodeKind::Wip => {
				let dash = gfx::Dash { pattern: vec![2.4, 1.9], offset: 0.0 };
				circle(scene, c, WIP_R - 0.75, 1.5, color, Some(dash));
			},
		}
		if n.head && n.kind != NodeKind::Avatar {
			circle(scene, c, DOT_R + 4.5, 1.0, accent.fade(0.55), None);
		}
		if n.local {
			let r = if n.kind == NodeKind::Avatar {
				AVATAR_R + 3.0
			} else {
				DOT_R + 3.0
			};
			let dash = gfx::Dash { pattern: vec![2.0, 2.0], offset: 0.0 };
			circle(scene, c, r, 1.2, color.fade(0.85), Some(dash));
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
		assert_eq!(window(0.0, 280.0, 1000), 0..(10 + OVERSCAN));
		let w = window(2800.0, 280.0, 1000);
		assert_eq!(w, (100 - OVERSCAN)..(110 + OVERSCAN));
		assert_eq!(window(27_900.0, 280.0, 1000), (996 - OVERSCAN)..1000);
		assert_eq!(window(0.0, 280.0, 3), 0..3);
		assert_eq!(window(500.0, 280.0, 0), 0..0);
		// A partial row at the bottom edge is rendered.
		assert_eq!(window(14.0, 280.0, 1000).end, 11 + OVERSCAN);
	}

	#[test]
	fn window_stays_small_for_huge_histories() {
		let w = window(1_500_000.0, 900.0, 100_000);
		assert!(w.len() <= 900 / 28 + 2 + 2 * OVERSCAN, "{w:?}");
		assert!(w.contains(&(1_500_000 / 28)));
	}

	#[test]
	fn reveal_leaves_visible_rows_alone() {
		assert_eq!(reveal_target(280.0, 0.0, 560.0), None);
		assert_eq!(reveal_target(0.0, 0.0, 560.0), None);
	}

	#[test]
	fn reveal_slides_near_rows_and_centres_far_ones() {
		// Just below the view: slides so the row sits a row above the edge.
		let (to, smooth) = reveal_target(560.0, 0.0, 560.0).unwrap();
		assert!(smooth);
		assert!((to - (560.0 + 2.0 * ROW_H - 560.0)).abs() < 0.01);
		// Just above: one row of context above it.
		let (to, smooth) = reveal_target(1000.0, 1010.0, 560.0).unwrap();
		assert!(smooth);
		assert!((to - (1000.0 - ROW_H)).abs() < 0.01);
		// Far away: centred, instantly.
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
	fn curves_leave_and_enter_vertically() {
		let points = curve([0.0, 0.0], [40.0, 28.0]);
		assert_eq!(points.first(), Some(&[0.0, 0.0]));
		assert_eq!(points.last(), Some(&[40.0, 28.0]));
		// Tangents are vertical at both ends.
		let (a, b) = (points[0], points[1]);
		assert!((b[0] - a[0]).abs() < (b[1] - a[1]).abs());
		let (y, z) = (points[points.len() - 2], points[points.len() - 1]);
		assert!((z[0] - y[0]).abs() < (z[1] - y[1]).abs());
		// Monotonic in both axes.
		assert!(
			points
				.windows(2)
				.all(|w| w[1][0] >= w[0][0] && w[1][1] >= w[0][1])
		);
		assert_eq!(curve([10.0, 0.0], [10.0, 14.0]), vec![[10.0, 0.0], [10.0, 14.0]]);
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
		let mut curved = curve([40.0, -14.0], [0.0, 0.0]);
		trim(&mut curved, [0.0, 0.0], 10.0);
		let end = *curved.last().unwrap();
		assert!((end[0].hypot(end[1]) - 10.0).abs() < 0.5, "{end:?}");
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
