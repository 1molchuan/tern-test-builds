//! The Files pane's Refs tab: every ref kind of the followed repository
//! ([`super::focused_root`]) at once, as a dense digest.
//!
//! Under the filter (`/` while the tab has focus, matching across every
//! kind, chips too), each kind is a section (kit `NavGroup`: label,
//! count, hover action; a click on its title folds it, persisted per kind;
//! a filter unfolds the sections with hits): branches as a folder tree of
//! 24px rows (the checked-out one bold with a check, ahead/behind beside it),
//! remotes as one row per remote with its branches beneath in a sub-list
//! capped at 5½ rows that scrolls inside behind a fade, tags and stashes as
//! chip clouds (the newest tag tinted), worktrees (linked ones, then the
//! repository's ovnfs checkouts, each with its branch and count of changes)
//! and submodules as rows.
//! Kinds with nothing to list fold into one dim line. Changes are not here:
//! the graph's working-tree row opens the Changes tab.
//!
//! The foot holds an in-progress-operation card and the branch footer
//! (head, ahead/behind, upstream and commit count under a hairline).
//!
//! Rows and chips: click jumps to the ref's commit in a git block on the
//! repository ([`super::reveal`]), double-click checks it out, right-click
//! (or ⌃-click) opens its menu (a branch folder's deletes the branches under
//! it, [`menus::branch_folder`]), branches and tags drag onto each other
//! ([`super::refdrag`]); ↑↓ move between them, ⏎ activates. The list is
//! one Tab stop (the row last focused); Esc in the filter clears it, then
//! goes back to that row. Each section rebuilds only when its content
//! changes, focus staying on the row it was on.

use std::{cmp::Ordering, path::PathBuf};

use stencil_git::{
	model::{Branch, Head, Oid, OperationKind, SubmoduleState, WorktreeKind, short},
	ops::Op,
	repos::Place,
};
use stencil_hash::HashSet;
use stencil_i18n::tr;
use stencil_kit::{
	DotState, NavGroup, NavGroupHandle, Selection, StatusDot, TreeDriver, TreeNav, TreeNavAction,
	TreeNavRow, TreeNodes, TreeSelectMode,
};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, Key, NodeId, PointerButton, ScrollBlock,
	css::{Keyword as K, Property as P},
	ui,
};
use stencil_window::grammar::Grammar;

use super::{
	Origin,
	dialog::Form,
	fmt,
	fold::{Keys, Probe},
	menus,
	menus::RefTarget,
	refdrag,
};
use crate::{filetree::FilesTab, view::Tern};

/// Remote branches a remote's sub-list shows before it scrolls.
const SUB_ROWS: usize = 5;

/// A kind of ref: one section of the digest, named in world commands
/// (`git refs fold tags`) by its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Grammar)]
pub enum Kind {
	/// Local branches (a folder tree on `/`).
	#[op("branches")]
	Branches,
	/// Remotes with their remote-tracking branches.
	#[op("remotes")]
	Remotes,
	/// Tags.
	#[op("tags")]
	Tags,
	/// Stash entries.
	#[op("stashes")]
	Stashes,
	/// Linked worktrees and ovnfs checkouts.
	#[op("worktrees")]
	Worktrees,
	/// Submodules.
	#[op("submodules")]
	Submodules,
}

impl Kind {
	/// Every kind in digest order.
	pub const ALL: [Self; 6] =
		[Self::Branches, Self::Remotes, Self::Tags, Self::Stashes, Self::Worktrees, Self::Submodules];

	/// The persisted key (`branches`, …).
	pub const fn key(self) -> &'static str {
		match self {
			Self::Branches => "branches",
			Self::Remotes => "remotes",
			Self::Tags => "tags",
			Self::Stashes => "stashes",
			Self::Worktrees => "worktrees",
			Self::Submodules => "submodules",
		}
	}

	/// Section title.
	fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Branches => tr!("git.refs.branches"),
			Self::Remotes => tr!("git.refs.remotes"),
			Self::Tags => tr!("git.refs.tags"),
			Self::Stashes => tr!("git.refs.stashes"),
			Self::Worktrees => tr!("git.refs.worktrees"),
			Self::Submodules => tr!("git.refs.submodules"),
		}
	}

	/// The header action: icon, label, title.
	fn action(
		self,
	) -> Option<(Icon, std::borrow::Cow<'static, str>, std::borrow::Cow<'static, str>)> {
		match self {
			Self::Branches => {
				Some((Icon::Plus, tr!("git.refs.new_branch"), tr!("git.refs.new_branch")))
			},
			Self::Remotes => {
				Some((Icon::Plus, tr!("git.refs.add_remote"), tr!("git.refs.add_remote")))
			},
			Self::Tags => Some((Icon::Plus, tr!("git.refs.new_tag"), tr!("git.refs.new_tag_at_head"))),
			Self::Stashes => {
				Some((Icon::Plus, tr!("git.refs.stash_changes"), tr!("git.refs.stash_changes")))
			},
			Self::Worktrees | Self::Submodules => None,
		}
	}

	/// Position in [`Self::ALL`].
	const fn index(self) -> usize {
		self as usize
	}
}

/// The Refs tab's nodes and state.
#[derive(Default)]
pub struct Refs {
	/// The mounted digest ([`mount`]).
	nodes: Option<Nodes>,
	/// The repository the tab last showed.
	pub(in crate::view::git) root: Option<Place>,
	/// Collapsed folder keys (`b:feature`, `b:feature/ui`) and remotes
	/// (`r:origin`).
	closed: Keys,
	/// The filter text.
	query: String,
	/// Sections folded while filtering (reset with the filter).
	shut: HashSet<Kind>,
	/// What each section last showed.
	shown: [Option<Section>; 6],
	/// What the chrome (foot) last showed.
	chrome: Option<Chrome>,
}

/// The mounted parts.
struct Nodes {
	/// `.ks`: filter, sections and foot.
	body:   NodeId,
	/// `label.nv-filter`.
	filter: NodeId,
	/// The filter `<input>`.
	input:  NodeId,
	/// `.ks-list`, the scrolling sections.
	list:   NodeId,
	/// One section per [`Kind`].
	groups: [NavGroupHandle; 6],
	/// `.nav-fold`: the empty kinds' line.
	fold:   NodeId,
	/// `.nv-empty`: nothing matches the filter.
	none:   NodeId,
	/// `.op-host` in the foot.
	op:     NodeId,
	/// `.gb-branch`, the branch footer.
	card:   NodeId,
}

/// One section's content and header count.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Section {
	/// Header count (hits while filtering).
	count:   usize,
	/// What it lists.
	content: Content,
}

/// What a section lists.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Content {
	/// Rows (branches, worktrees, submodules).
	Rows(Vec<Row>),
	/// Remotes, each with its branches.
	Remotes(Vec<Remote>),
	/// A chip cloud (tags, stashes).
	Chips(Vec<Chip>),
}

impl Content {
	/// Nothing to list.
	const fn is_empty(&self) -> bool {
		match self {
			Self::Rows(v) => v.is_empty(),
			Self::Remotes(v) => v.is_empty(),
			Self::Chips(v) => v.is_empty(),
		}
	}
}

/// One row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
	/// What it is.
	item:  Item,
	/// Dim leading part of the label (a remote branch's folders).
	dim:   String,
	/// Label text.
	label: String,
	/// Nesting depth.
	depth: u8,
	/// Trailing meta.
	meta:  Meta,
	/// Checked out.
	cur:   bool,
}

/// A remote and its branches.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Remote {
	/// Its name.
	name:   String,
	/// Its branches (hits while filtering).
	count:  usize,
	/// Its sub-list is closed.
	closed: bool,
	/// Its branch rows (none when closed).
	rows:   Vec<Row>,
}

/// One chip.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Chip {
	/// What it is.
	item:   Item,
	/// Label text.
	label:  String,
	/// Tooltip.
	title:  String,
	/// The newest tag.
	latest: bool,
}

/// What a row or chip stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Item {
	/// A collapsible folder or remote (`key` in [`Refs::closed`]).
	Folder {
		/// Collapse key.
		key:    String,
		/// Collapsed.
		closed: bool,
	},
	/// A local branch.
	Branch {
		/// Full name.
		name:   String,
		/// Tip.
		target: Oid,
	},
	/// A remote-tracking branch.
	Remote {
		/// Remote name.
		remote: String,
		/// Name on the remote.
		name:   String,
		/// Tip.
		target: Oid,
	},
	/// A tag.
	Tag {
		/// Name.
		name:   String,
		/// Commit.
		target: Oid,
	},
	/// A stash entry.
	Stash {
		/// `stash@{index}`.
		index:  usize,
		/// Its commit.
		target: Oid,
	},
	/// A linked worktree or an ovnfs checkout.
	Worktree {
		/// Its root.
		path: PathBuf,
		/// Which of the two.
		kind: WorktreeKind,
	},
	/// A submodule.
	Submodule {
		/// Its path.
		path: String,
	},
}

/// A row's trailing meta.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Meta {
	/// Nothing.
	None,
	/// Plain text.
	Text(String),
	/// Ahead / behind counts.
	AheadBehind(u32, u32),
	/// Upstream gone.
	Gone,
}

/// Foot state and which kinds have anything.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Chrome {
	/// Commits loaded (and whether more exist).
	commits: (usize, bool),
	/// The branch footer.
	card:    Option<Card>,
	/// The in-progress operation: kind and conflicts.
	op:      Option<(OperationKind, Vec<String>)>,
	/// Kinds with something to list (remotes: any remote).
	present: [bool; 6],
}

/// The branch footer.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Card {
	/// Head label.
	head:     String,
	/// Detached.
	detached: bool,
	/// Upstream name.
	upstream: Option<String>,
	/// Ahead / behind.
	ab:       (u32, u32),
	/// Operations in flight.
	running:  Vec<String>,
	/// Unix seconds of the last fetch.
	fetched:  Option<i64>,
	/// Still loading.
	loading:  bool,
}

/// Mounts the digest into the Files pane's Refs tab body (the pane calls
/// this once it mounted its tab bodies).
pub fn mount(app: &mut Tern) {
	let host = crate::view::files::tab_body(app, FilesTab::Refs);
	if !app.ui.contains(host) {
		return;
	}
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div ref=body class="ks">
			<label ref=filter class="nv-filter">
				<i:funnel/>
				<input ref=input placeholder={tr!("git.refs.filter_refs")} aria-label={tr!("git.refs.filter_refs")} autocomplete="off" spellcheck="false"/>
				<button ref=clear class="x" aria-label={tr!("git.refs.clear_filter")} title={tr!("git.refs.clear_filter_esc")}><i:x/></button>
			</label>
			<nav ref=list class="ks-list" aria-label={tr!("git.refs.refs")}/>
			<div class="ks-foot">
				<div ref=op class="op-host" style="display:contents"/>
				<div ref=card class="gb-branch"/>
			</div>
		</div>
	);
	let groups = Kind::ALL.map(|kind| {
		let mut g = NavGroup::<Tern>::default()
			.key(kind.key())
			.label(&kind.label())
			.on_toggle(move |app: &mut Tern, &folded| fold(app, kind, folded));
		if let Some(action) = kind.action() {
			g = g
				.action((action.0, &action.1, &action.2))
				.on_action(move |app: &mut Tern| act(app, kind));
		}
		Component::mount(g, &mut app.ui, r.list)
	});
	let ui = &mut app.ui;
	let fold = ui!(ui, r.list => <div class="nav-fold"><span class="lbl"/></div>).root;
	let none = stencil_kit::Empty::default()
		.skin(stencil_kit::EmptySkin { root: "nv-empty", ..Default::default() })
		.mount(ui, r.list)
		.root;
	wire_filter(app, r.input, r.clear);
	wire_keys(app, r.list);
	app.git.refs = Refs {
		nodes: Some(Nodes {
			body: r.body,
			filter: r.filter,
			input: r.input,
			list: r.list,
			groups,
			fold,
			none,
			op: r.op,
			card: r.card,
		}),
		..Refs::default()
	};
}

/// The repository the tab acts on.
fn origin(app: &Tern) -> Option<Origin> {
	app.git.refs.root.clone().map(Origin::repo)
}

/// The filter's typing, Esc (clear, then blur), ↓ (into the list) and
/// clear button.
fn wire_filter(app: &mut Tern, input: NodeId, clear: NodeId) {
	let ui = &mut app.ui;
	ui.on(input, EventKind::Input, |app: &mut Tern, ev: &mut Event| {
		let text = app.ui.input_value(ev.target).to_owned();
		set_query(app, &text);
	});
	ui.on(input, EventKind::KeyDown, |app: &mut Tern, ev: &mut Event| match ev.key {
		Some(Key::Escape) => {
			if app.git.refs.query.is_empty() {
				// Out of the filter: to the list's row, else the focused pane.
				let stop = focusables(app).into_iter().find(|&n| {
					app.ui
						.attr(n, "tabindex")
						.and_then(|v| v.text().map(|t| t == "0"))
						== Some(true)
				});
				match stop {
					Some(row) => focus(app, row),
					None => crate::view::stage::focus_grid(app),
				}
			} else {
				clear_filter(app);
			}
			ev.prevent();
			ev.stop();
		},
		Some(Key::Down) => {
			if let Some(&first) = focusables(app).first() {
				focus(app, first);
			}
			ev.prevent();
			ev.stop();
		},
		_ => {},
	});
	ui.on(clear, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		clear_filter(app);
		app.ui.focus(input);
		ev.prevent();
	});
}

/// Navigate the list's rows, chips and section titles. Up from the first
/// returns to the filter; the list is one Tab stop ([`rove`]).
fn wire_keys(app: &mut Tern, list: NodeId) {
	app.ui.set_state(list, TreeNav::default());
	app.ui.set_state(list, Selection::<NodeId>::new());
	app.ui
		.on(list, EventKind::FocusIn, |app: &mut Tern, ev: &mut Event| {
			rove(app, Some(ev.target));
		});
	app.ui
		.on(list, EventKind::KeyDown, move |app: &mut Tern, ev: &mut Event| {
			let Some(key) = ev.key.clone() else {
				return;
			};
			if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
				return;
			}
			// Leave activation to the buttons and existing Git shortcuts to
			// the window. Other printable keys can drive type-ahead.
			if matches!(
				key,
				Key::Enter
					| Key::Char(
						'/' | 'j' | 'k' | 'w' | 'c' | 'r' | 'b' | 'v' | 'z' | 'e' | 's' | 'u' | 'x'
					)
			) {
				return;
			}
			let all = focusables(app);
			let at = all.iter().position(|&n| n == ev.target);
			if matches!(key, Key::Up) && at == Some(0) {
				if let Some(input) = app.git.refs.nodes.as_ref().map(|n| n.input) {
					app.ui.focus(input);
				}
				ev.prevent();
				ev.stop();
				return;
			}
			let labels: Vec<String> = all
				.iter()
				.map(|&node| {
					let label = app
						.ui
						.children(node)
						.iter()
						.copied()
						.find(|&child| app.ui.has_class(child, "lbl"))
						.unwrap_or(node);
					app.ui.text_content(label)
				})
				.collect();
			let rows: Vec<_> = all
				.iter()
				.enumerate()
				.map(|(i, &node)| {
					let depth = app
						.ui
						.attr(node, "data-ref-depth")
						.and_then(|v| v.text()?.parse::<usize>().ok())
						.unwrap_or(0);
					let expanded = app
						.ui
						.attr(node, "aria-expanded")
						.and_then(|v| v.text().map(|t| t == "true"));
					TreeNavRow {
						depth,
						has_children: expanded.is_some() && app.ui.has_class(node, "folder"),
						open: expanded == Some(true),
						label: &labels[i],
					}
				})
				.collect();
			let scroller = app.ui.closest(ev.target, ".ks-sub").unwrap_or(list);
			let driver = TreeDriver {
				root: list,
				scroller,
				stride: app.ui.zoom_of(list).window(24.0),
				nodes: TreeNodes::Roving(&all),
				keys: &all,
				rows: &rows,
				mode: TreeSelectMode::Cursor,
			};
			let page = driver.page(&app.ui);
			let Some(nav) = app.ui.state_mut::<TreeNav>(list) else {
				return;
			};
			let action = nav.key(key, &rows, at, page, ev.time);
			let Some(mut selection) = app.ui.take_state::<Selection<NodeId>>(list) else {
				return;
			};
			selection.retain(|key| all.contains(key));
			if let Some(index) = at {
				selection.set_cursor(all[index]);
			}
			let action = driver.apply(&mut app.ui, &mut selection, action);
			app.ui.set_state(list, selection);
			match action {
				TreeNavAction::Move(_) => {},
				TreeNavAction::Fold(_) => {
					if let Some(node) = at.map(|i| all[i])
						&& let Some(key) = app
							.ui
							.attr(node, "data-ref-fold")
							.and_then(|v| v.text().map(|t| t.into_owned()))
					{
						app.git.refs.closed.toggle(&key);
						sync(app);
					}
				},
				TreeNavAction::Handled => {},
				TreeNavAction::Activate | TreeNavAction::Ignored => return,
			}
			ev.prevent();
			ev.stop();
		});
}

/// The list's buttons in document order, skipping hidden sections and the
/// insides of folded ones.
fn focusables(app: &Tern) -> Vec<NodeId> {
	let mut out = Vec::new();
	let Some(n) = &app.git.refs.nodes else {
		return out;
	};
	let mut stack = vec![n.list];
	while let Some(node) = stack.pop() {
		let folded =
			app.ui.has_class(node, "nav-items") && app.ui.closest(node, ".collapsed").is_some();
		if folded || app.ui.has_class(node, "gone") {
			continue;
		}
		if app.ui.matches(node, "button") {
			out.push(node);
			continue;
		}
		stack.extend(app.ui.children(node).iter().rev().copied());
	}
	out
}

/// Makes one of the list's buttons its Tab stop (`tabindex="0"`, the
/// others `-1`): `stop`, else the one that was, else the first.
fn rove(app: &mut Tern, stop: Option<NodeId>) {
	let all = focusables(app);
	let is_stop = |app: &Tern, n: NodeId| {
		app.ui
			.attr(n, "tabindex")
			.and_then(|v| v.text().map(|t| t == "0"))
			== Some(true)
	};
	let stop = stop
		.filter(|s| all.contains(s))
		.or_else(|| all.iter().copied().find(|&n| is_stop(app, n)))
		.or_else(|| all.first().copied());
	for n in all {
		let index = if Some(n) == stop { "0" } else { "-1" };
		if app
			.ui
			.attr(n, "tabindex")
			.and_then(|v| v.text().map(|t| t == index))
			!= Some(true)
		{
			app.ui.set_attr(n, "tabindex", index);
		}
	}
}

/// Focuses `node`, scrolling it into view.
fn focus(app: &mut Tern, node: NodeId) {
	app.ui.focus(node);
	app.ui.scroll_into_view(node, ScrollBlock::Nearest);
}

/// Sets the filter text (a new filter forgets folds made during the last).
fn set_query(app: &mut Tern, text: &str) {
	if text.trim().is_empty() || app.git.refs.query.trim().is_empty() {
		app.git.refs.shut.clear();
	}
	text.clone_into(&mut app.git.refs.query);
	if let Some(n) = &app.git.refs.nodes {
		let filter = n.filter;
		app.ui.toggle_class(filter, "has", !text.is_empty());
	}
	sync(app);
}

/// Types `text` into the filter.
pub fn filter(app: &mut Tern, text: &str) {
	if let Some(n) = &app.git.refs.nodes {
		let input = n.input;
		app.ui.set_input_value(input, text);
	}
	set_query(app, text);
}

/// Empties the filter.
fn clear_filter(app: &mut Tern) {
	filter(app, "");
}

/// A click on section `kind`'s title folded (or unfolded) it: persisted,
/// or only for this filter while one is typed.
fn fold(app: &mut Tern, kind: Kind, folded: bool) {
	if app.git.refs.query.trim().is_empty() {
		set_folded(app, kind, folded);
		app.session.save_settings();
	} else if folded {
		app.git.refs.shut.insert(kind);
	} else {
		app.git.refs.shut.remove(&kind);
	}
	sync(app);
}

/// Folds or unfolds section `kind` in the settings (not saved).
pub fn set_folded(app: &mut Tern, kind: Kind, folded: bool) {
	let list = &mut app.session.settings.git.sidebar_folded;
	list.retain(|k| k != kind.key());
	if folded {
		list.push(kind.key().to_owned());
	}
}

/// Whether the tab (its filter or list) has keyboard focus.
pub fn has_focus(app: &Tern) -> bool {
	let Some(n) = &app.git.refs.nodes else {
		return false;
	};
	let body = n.body;
	app.ui
		.focused()
		.is_some_and(|f| f == body || app.ui.ancestors(f).any(|a| a == body))
}

/// `/` while the tab has focus: focuses the filter.
pub fn focus_filter(app: &mut Tern) {
	if let Some(n) = &app.git.refs.nodes {
		let input = n.input;
		app.ui.focus(input);
	}
}

/// The tab's shape for `state`: the filter, folded kinds and each section
/// (count, on screen, folded).
pub fn state(app: &Tern) -> serde_json::Value {
	let sections: Vec<serde_json::Value> = Kind::ALL
		.iter()
		.zip(&app.git.refs.shown)
		.map(|(kind, shown)| {
			serde_json::json!({
				"kind": kind.key(),
				"count": shown.as_ref().map_or_default(|s| s.count),
				"shown": shown.as_ref().is_some_and(|s| !s.content.is_empty()),
				"folded": folded(app, *kind),
			})
		})
		.collect();
	serde_json::json!({
		"filter": app.git.refs.query,
		"folded": app.session.settings.git.sidebar_folded,
		"sections": sections,
	})
}

/// Whether section `kind` shows folded: persisted, or while filtering only
/// when folded during this filter.
fn folded(app: &Tern, kind: Kind) -> bool {
	if app.git.refs.query.trim().is_empty() {
		app.session
			.settings
			.git
			.sidebar_folded
			.iter()
			.any(|k| k == kind.key())
	} else {
		app.git.refs.shut.contains(&kind)
	}
}

/// Section `kind`'s header action.
fn act(app: &mut Tern, kind: Kind) {
	let Some(origin) = origin(app) else {
		return;
	};
	match kind {
		Kind::Branches => super::toolbar::new_branch(app, &origin),
		Kind::Remotes => super::dialog::open(app, &origin, Form::AddRemote),
		Kind::Tags => {
			let at = app.session.repos.get(&origin.root).and_then(|r| {
				r.sel
					.commit()
					.map(str::to_owned)
					.or_else(|| r.snap.head.oid().map(str::to_owned))
			});
			if let Some(at) = at {
				super::dialog::open(app, &origin, Form::CreateTag { at });
			}
		},
		Kind::Stashes => super::dialog::open(app, &origin, Form::Stash),
		Kind::Worktrees | Kind::Submodules => {},
	}
}

// ------------------------------------------------------------------ models

/// Section `kind` for the followed repository and filter (empty content:
/// the section hides).
fn section(app: &Tern, kind: Kind) -> Section {
	let empty = Section { count: 0, content: Content::Rows(Vec::new()) };
	let Some(repo) = app
		.git
		.refs
		.root
		.as_ref()
		.and_then(|root| app.session.repos.get(root))
	else {
		return empty;
	};
	let snap = &repo.snap;
	let q = app.git.refs.query.trim().to_lowercase();
	let keep = |name: &str| q.is_empty() || name.to_lowercase().contains(&q);
	let mut closed = app.git.refs.closed.probe();
	match kind {
		Kind::Branches => {
			let current = snap.head.branch();
			let locals: Vec<&Branch> = snap
				.branches
				.iter()
				.filter(|b| b.remote.is_none() && keep(&b.name))
				.collect();
			let mut rows = Vec::new();
			tree(
				&locals,
				|b| b.name.as_str(),
				"b:",
				0,
				&mut closed,
				!q.is_empty(),
				&mut rows,
				&|b, label, depth| Row {
					item: Item::Branch { name: b.name.clone(), target: b.target.clone() },
					dim: String::new(),
					label,
					depth,
					meta: if b.gone {
						Meta::Gone
					} else if b.ahead > 0 || b.behind > 0 {
						Meta::AheadBehind(b.ahead, b.behind)
					} else {
						Meta::None
					},
					cur: current == Some(b.name.as_str()),
				},
			);
			Section { count: locals.len(), content: Content::Rows(rows) }
		},
		Kind::Remotes => {
			let mut remotes = Vec::new();
			let mut count = 0;
			for remote in &snap.remotes {
				let mut list: Vec<&Branch> = snap
					.branches
					.iter()
					.filter(|b| {
						b.remote.as_deref() == Some(&remote.name)
							&& !b.name.ends_with("/HEAD")
							&& keep(&b.name)
					})
					.collect();
				if list.is_empty() && !q.is_empty() {
					continue;
				}
				list.sort_by(|a, b| a.short().cmp(b.short()));
				count += list.len();
				let is_closed = q.is_empty() && closed.is_closed(&["r:", &remote.name]);
				let rows = if is_closed {
					Vec::new()
				} else {
					list
						.iter()
						.map(|b| {
							let name = b.short();
							let (dim, leaf) = name.rsplit_once('/').map_or(("", name), |(d, l)| (d, l));
							Row {
								item:  Item::Remote {
									remote: remote.name.clone(),
									name:   name.to_owned(),
									target: b.target.clone(),
								},
								dim:   if dim.is_empty() {
									String::new()
								} else {
									format!("{dim}/")
								},
								label: leaf.to_owned(),
								depth: 1,
								meta:  Meta::None,
								cur:   false,
							}
						})
						.collect()
				};
				remotes.push(Remote {
					name: remote.name.clone(),
					count: list.len(),
					closed: is_closed,
					rows,
				});
			}
			Section { count, content: Content::Remotes(remotes) }
		},
		Kind::Tags => {
			let mut tags: Vec<_> = snap.tags.iter().collect();
			tags.sort_by(|a, b| version_cmp(&b.name, &a.name));
			let newest = tags.first().map(|t| t.name.clone());
			let chips: Vec<Chip> = tags
				.into_iter()
				.filter(|t| keep(&t.name))
				.map(|t| Chip {
					item:   Item::Tag { name: t.name.clone(), target: t.target.clone() },
					label:  t.name.clone(),
					title:  format!("{} · {}", t.name, short(&t.target)),
					latest: newest.as_deref() == Some(t.name.as_str()),
				})
				.collect();
			Section { count: chips.len(), content: Content::Chips(chips) }
		},
		Kind::Stashes => {
			let now = fmt::now();
			let chips: Vec<Chip> = snap
				.stashes
				.iter()
				.map(|s| (s, stash_label(&s.message)))
				.filter(|(_, l)| keep(l))
				.map(|(s, label)| Chip {
					item: Item::Stash { index: s.index, target: s.target.clone() },
					label,
					title: format!(
						"stash@{{{}}} · {}",
						s.index,
						stencil_time::ago(now, s.time, stencil_time::Format::COMPACT)
					),
					latest: false,
				})
				.collect();
			Section { count: chips.len(), content: Content::Chips(chips) }
		},
		Kind::Worktrees => {
			let rows: Vec<Row> = snap
				.worktrees
				.iter()
				.filter(|w| keep(&w.name))
				.map(|w| Row {
					item:  Item::Worktree { path: w.path.clone(), kind: w.kind },
					dim:   String::new(),
					label: w.name.clone(),
					depth: 0,
					meta:  Meta::Text(match (&w.branch, w.changes) {
						(Some(b), 0) => b.clone(),
						(Some(b), n) => format!("{b} · {n}"),
						(None, 0) => tr!("git.refs.detached").into_owned(),
						(None, n) => tr!("git.refs.detached_n", n = n),
					}),
					cur:   false,
				})
				.collect();
			Section { count: rows.len(), content: Content::Rows(rows) }
		},
		Kind::Submodules => {
			let rows: Vec<Row> = snap
				.submodules
				.iter()
				.filter(|s| keep(&s.path))
				.map(|s| Row {
					item:  Item::Submodule { path: s.path.clone() },
					dim:   String::new(),
					label: s.path.clone(),
					depth: 0,
					meta:  Meta::Text(
						match s.state {
							SubmoduleState::Current => std::borrow::Cow::Borrowed(short(&s.oid)),
							SubmoduleState::Uninitialized => tr!("git.refs.not_initialized"),
							SubmoduleState::Modified => tr!("git.refs.modified"),
							SubmoduleState::Conflicted => tr!("git.refs.conflicted"),
						}
						.into_owned(),
					),
					cur:   false,
				})
				.collect();
			Section { count: rows.len(), content: Content::Rows(rows) }
		},
	}
}

/// A stash message without git's `On <branch>: ` prefix, or `WIP on
/// <branch>: <sha> ` for a stash without a message.
fn stash_label(message: &str) -> String {
	let Some((head, rest)) = message
		.split_once(": ")
		.filter(|(_, rest)| !rest.is_empty())
	else {
		return message.to_owned();
	};
	if head.starts_with("On ") {
		return rest.to_owned();
	}
	if !head.starts_with("WIP on ") {
		return message.to_owned();
	}
	rest
		.split_once(' ')
		.filter(|(sha, subject)| {
			sha.len() >= 7 && sha.bytes().all(|b| b.is_ascii_hexdigit()) && !subject.is_empty()
		})
		.map_or(rest, |(_, subject)| subject)
		.to_owned()
}

/// Version-aware name order: digit runs compare as numbers, and a
/// pre-release (`v1.0.0-rc1`) sorts before its release (`v1.0.0`).
fn version_cmp(a: &str, b: &str) -> Ordering {
	let (mut x, mut y) = (a, b);
	loop {
		match (x.is_empty(), y.is_empty()) {
			(true, true) => return Ordering::Equal,
			(true, false) => {
				return if y.starts_with('-') {
					Ordering::Greater
				} else {
					Ordering::Less
				};
			},
			(false, true) => {
				return if x.starts_with('-') {
					Ordering::Less
				} else {
					Ordering::Greater
				};
			},
			(false, false) => {},
		}
		let run = |s: &str| {
			let digit = s.starts_with(|c: char| c.is_ascii_digit());
			let end = s
				.find(|c: char| c.is_ascii_digit() != digit)
				.unwrap_or(s.len());
			(digit, end)
		};
		let ((dx, ex), (dy, ey)) = (run(x), run(y));
		let (rx, ry) = (&x[..ex], &y[..ey]);
		let ord = if dx && dy {
			let (tx, ty) = (rx.trim_start_matches('0'), ry.trim_start_matches('0'));
			tx.len().cmp(&ty.len()).then_with(|| tx.cmp(ty))
		} else {
			rx.cmp(ry)
		};
		if ord != Ordering::Equal {
			return ord;
		}
		x = &x[ex..];
		y = &y[ey..];
	}
}

/// Appends `items` as a folder tree on `/` (flat when `flat`): folders
/// keyed `prefix + path`, leaves built by `leaf(item, label, depth)`.
#[allow(clippy::too_many_arguments, reason = "a private recursive builder")]
fn tree<T>(
	items: &[&T],
	name: fn(&T) -> &str,
	prefix: &str,
	depth: u8,
	closed: &mut Probe<'_>,
	flat: bool,
	out: &mut Vec<Row>,
	leaf: &dyn Fn(&T, String, u8) -> Row,
) {
	if flat {
		for item in items {
			out.push(leaf(item, name(item).to_owned(), depth));
		}
		return;
	}
	let mut sorted: Vec<&T> = items.to_vec();
	sorted.sort_by(|a, b| name(a).cmp(name(b)));
	nest(&sorted, name, prefix, "", depth, closed, out, leaf);
}

/// One level of [`tree`]: names under `path` (a folder path ending in `/`
/// or empty).
#[allow(clippy::too_many_arguments, reason = "a private recursive builder")]
fn nest<T>(
	items: &[&T],
	name: fn(&T) -> &str,
	prefix: &str,
	path: &str,
	depth: u8,
	closed: &mut Probe<'_>,
	out: &mut Vec<Row>,
	leaf: &dyn Fn(&T, String, u8) -> Row,
) {
	let mut i = 0;
	while i < items.len() {
		let rest = &name(items[i])[path.len()..];
		match rest.split_once('/') {
			None => {
				out.push(leaf(items[i], rest.to_owned(), depth));
				i += 1;
			},
			Some((folder, _)) => {
				let sub = format!("{path}{folder}/");
				let end = items[i..]
					.iter()
					.position(|t| !name(t).starts_with(&sub))
					.map_or(items.len(), |n| i + n);
				let is_closed = closed.is_closed(&[prefix, path, folder]);
				out.push(Row {
					item: Item::Folder { key: closed.key().to_owned(), closed: is_closed },
					dim: String::new(),
					label: folder.to_owned(),
					depth,
					meta: Meta::Text((end - i).to_string()),
					cur: false,
				});
				if !is_closed {
					nest(&items[i..end], name, prefix, &sub, depth + 1, closed, out, leaf);
				}
				i = end;
			},
		}
	}
}

/// Foot state and which kinds have anything.
fn chrome(app: &Tern) -> Chrome {
	let Some(repo) = app
		.git
		.refs
		.root
		.as_ref()
		.and_then(|root| app.session.repos.get(root))
	else {
		return Chrome { commits: (0, false), card: None, op: None, present: [false; 6] };
	};
	let snap = &repo.snap;
	let current = snap.branches.iter().find(|b| b.current);
	let (head, detached) = match &snap.head {
		Head::Branch { name, .. } => (name.clone(), false),
		Head::Detached { oid } => (short(oid).to_owned(), true),
	};
	let present = [
		snap.branches.iter().any(|b| b.remote.is_none()),
		!snap.remotes.is_empty(),
		!snap.tags.is_empty(),
		!snap.stashes.is_empty(),
		!snap.worktrees.is_empty(),
		!snap.submodules.is_empty(),
	];
	Chrome {
		commits: (snap.commits.len(), snap.has_more),
		card: Some(Card {
			head,
			detached,
			upstream: current.and_then(|b| b.upstream.clone()),
			ab: current.map_or_default(|b| (b.ahead, b.behind)),
			running: repo.running.iter().map(|p| p.label.clone()).collect(),
			fetched: repo.last_fetch,
			loading: !repo.ready,
		}),
		op: snap
			.operation
			.as_ref()
			.map(|o| (o.kind, o.conflicts.clone())),
		present,
	}
}

/// `No stashes, worktrees or submodules` for the kinds without `present`.
fn fold_line(present: [bool; 6]) -> String {
	let empty: Vec<String> = Kind::ALL
		.iter()
		.zip(present)
		.filter(|&(_, p)| !p)
		.map(|(k, _)| k.label().to_lowercase())
		.collect();
	match empty.as_slice() {
		[] => String::new(),
		[one] => tr!("git.refs.no_one", one = one),
		[init @ .., last] => tr!("git.refs.no_value_or_last", value = init.join(", "), last = last),
	}
}

// -------------------------------------------------------------------- sync

/// While the tab shows, follows the focused repository (opening it once)
/// and brings the tab to it: sections and foot, each only when it changed.
///
/// Hidden, it follows nothing, so moving focus between checkouts opens no
/// repository for it.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("git_refs_sync").entered();
	let Some(body) = app.git.refs.nodes.as_ref().map(|n| n.body) else {
		return;
	};
	if !app.ui.contains(body)
		|| !crate::view::files::is_open(app)
		|| crate::view::files::tab(app) != FilesTab::Refs
	{
		app.git.refs.root = None;
		return;
	}
	// Empty while the repository is found, and after a failed open (the
	// Files pane hides the tab outside a checkout).
	app.git.refs.root = super::focused_root(app).and_then(|dir| app.session.repos.open(&dir).root());
	let repo = app.git.refs.root.is_some();
	let chrome = chrome(app);
	let filtering = !app.git.refs.query.trim().is_empty();
	let mut hits = 0;
	let list = app.git.refs.nodes.as_ref().map(|n| n.list);
	let kept = list.and_then(|list| super::keep(&mut app.ui, list));
	for kind in Kind::ALL {
		let next = section(app, kind);
		hits += next.count;
		let i = kind.index();
		let Some(n) = &app.git.refs.nodes else {
			return;
		};
		let group = n.groups[i];
		if app.git.refs.shown[i].as_ref() != Some(&next) {
			mount_section(app, group, &next);
			app.git.refs.shown[i] = Some(next);
		}
		let fold = folded(app, kind);
		group.set_collapsed(&mut app.ui, fold);
	}
	if let Some(list) = list {
		super::refocus(&mut app.ui, list, kept);
	}
	rove(app, None);
	let Some(n) = &app.git.refs.nodes else {
		return;
	};
	let (fold, none, filter) = (n.fold, n.none, n.filter);
	let line = if repo && !filtering {
		fold_line(chrome.present)
	} else {
		String::new()
	};
	let lbl = app.ui.children(fold).first().copied();
	if let Some(lbl) = lbl
		&& app.ui.text_content(lbl) != line
	{
		app.ui.set_text(lbl, &line);
	}
	app.ui.toggle_class(fold, "gone", line.is_empty());
	let miss = repo && filtering && hits == 0;
	if miss {
		let text = tr!("git.refs.no_refs_match_value", value = app.git.refs.query.trim());
		app.ui.set_text(none, &text);
	}
	app.ui.toggle_class(none, "gone", !miss);
	app.ui.toggle_class(filter, "gone", !repo);
	if app.git.refs.chrome.as_ref() != Some(&chrome) {
		sync_chrome(app, &chrome);
		app.git.refs.chrome = Some(chrome);
	}
}

/// Replaces a section's content and count (hidden when empty).
fn mount_section(app: &mut Tern, group: NavGroupHandle, s: &Section) {
	let items = group.items;
	app.ui.clear_children(items);
	app.ui
		.toggle_class(group.root, "gone", s.content.is_empty());
	group.set_count(&mut app.ui, s.count);
	match &s.content {
		Content::Rows(rows) => {
			for row in rows {
				mount_row(app, items, row);
			}
		},
		Content::Remotes(remotes) => {
			for remote in remotes {
				mount_remote(app, items, remote);
			}
		},
		Content::Chips(chips) => {
			let cloud = ui!(&mut app.ui, items => <div class="ks-cloud"/>).root;
			for chip in chips {
				mount_chip(app, cloud, chip);
			}
		},
	}
}

/// One remote: its row, then its branches' sub-list (capped, fading when
/// it scrolls).
fn mount_remote(app: &mut Tern, items: NodeId, remote: &Remote) {
	let key = format!("r:{}", remote.name);
	let ui = &mut app.ui;
	let r = ui!(ui, items =>
		<button ref=el class="nav-row folder ks-remote" class:closed={remote.closed}
			aria-expanded={if remote.closed { "false" } else { "true" }}
			title={format!("{} · {}", remote.name, tr!("git.refs.count_plural_one_branch_other_branches", count = remote.count))}>
			<i:chev class="fchev"/>
			<i:globe/>
			<span class="lbl">{remote.name.clone()}</span>
			<span class="meta">{remote.count.to_string()}</span>
		</button>
	);
	app.ui.set_attr(r.el, "data-ref-depth", "0");
	app.ui.set_attr(r.el, "data-ref-fold", key.clone());
	wire(app, r.el, Item::Folder { key, closed: remote.closed });
	if remote.rows.is_empty() {
		return;
	}
	let sub =
		ui!(&mut app.ui, items => <div class="ks-sub" class:ovf={remote.rows.len() > SUB_ROWS}/>)
			.root;
	for row in &remote.rows {
		mount_row(app, sub, row);
	}
	if remote.rows.len() > SUB_ROWS {
		// The fade says “more below” until the sub-list reaches its end.
		app.ui.on(sub, EventKind::Scroll, move |app: &mut Tern, _| {
			let end = app.ui.node(sub).scroll[1] >= app.ui.max_scroll(sub)[1] - 1.0;
			app.ui.toggle_class(sub, "end", end);
		});
	}
}

/// Mounts one row into `items`.
fn mount_row(app: &mut Tern, items: NodeId, row: &Row) {
	let ui = &mut app.ui;
	let folder = matches!(row.item, Item::Folder { .. });
	let closed = matches!(row.item, Item::Folder { closed: true, .. });
	let icon = match &row.item {
		Item::Folder { .. } => Icon::Folder,
		Item::Branch { .. } => super::ref_label::icon(super::ref_label::Identity {
			kind:     stencil_git::model::RefKind::Branch,
			local:    true,
			head:     row.cur,
			checkout: false,
		}),
		Item::Remote { .. } => super::ref_label::icon(super::ref_label::Identity {
			kind:     stencil_git::model::RefKind::Branch,
			local:    true,
			head:     false,
			checkout: false,
		}),
		Item::Tag { .. } => super::ref_label::icon(super::ref_label::Identity {
			kind:     stencil_git::model::RefKind::Tag,
			local:    false,
			head:     false,
			checkout: false,
		}),
		Item::Stash { .. } => Icon::Stash,
		Item::Worktree { kind, .. } => super::ref_label::icon(super::ref_label::Identity {
			kind:     stencil_git::model::RefKind::Worktree,
			local:    false,
			head:     false,
			checkout: *kind == WorktreeKind::Checkout,
		}),
		Item::Submodule { .. } => Icon::Box,
	};
	let full = match &row.item {
		Item::Worktree { path, kind: WorktreeKind::Checkout } => {
			tr!(
				"git.refs.ovnfs_checkout_value_value2",
				value = &row.label,
				value2 = stencil_i18n::Arg::display(&path.display())
			)
		},
		_ => format!("{}{}", row.dim, row.label),
	};
	let r = ui!(ui, items =>
		<button ref=el class="nav-row" class:cur={row.cur} class:folder={folder} class:closed={closed} title={full}>
			if folder { <i:chev class="fchev"/> }
			{icon}
			<span ref=lbl class="lbl"/>
			<span ref=meta class="meta"/>
		</button>
	);
	ui.set_attr(r.el, "data-ref-depth", row.depth.to_string());
	if let Item::Folder { key, .. } = &row.item {
		ui.set_attr(r.el, "aria-expanded", if closed { "false" } else { "true" });
		ui.set_attr(r.el, "data-ref-fold", key.clone());
	}
	if row.dim.is_empty() {
		ui.set_text(r.lbl, &row.label);
	} else {
		ui!(ui, r.lbl => <span class="dim">{row.dim.clone()}</span>);
		ui!(ui, r.lbl => <span>{row.label.clone()}</span>);
	}
	if row.depth > 0 {
		ui.add_class(r.el, &format!("depth-{}", row.depth.min(4)));
	}
	match &row.meta {
		Meta::None => {},
		Meta::Text(t) => ui.set_text(r.meta, t),
		Meta::Gone => {
			ui!(ui, r.meta => <span class="gone">{tr!("git.refs.gone")}</span>);
		},
		Meta::AheadBehind(a, b) => {
			let ab = ui!(ui, r.meta => <span class="ab"/>).root;
			if *a > 0 {
				ui!(ui, ab => <span class="up">{format!("↑{a}")}</span>);
			}
			if *b > 0 {
				ui!(ui, ab => <span class="dn">{format!("↓{b}")}</span>);
			}
		},
	}
	wire(app, r.el, row.item.clone());
}

/// Mounts one chip into `cloud`.
fn mount_chip(app: &mut Tern, cloud: NodeId, chip: &Chip) {
	let stash = matches!(chip.item, Item::Stash { .. });
	let r = ui!(&mut app.ui, cloud =>
		<button ref=el class="ks-chip" class:latest={chip.latest} class:st={stash} title={chip.title.clone()}>
			if stash { <i:stash/> }
			<span>{chip.label.clone()}</span>
		</button>
	);
	wire(app, r.el, chip.item.clone());
}

/// A row's or chip's handlers: drag (refs), click, double-click, menu.
fn wire(app: &mut Tern, el: NodeId, item: Item) {
	let target = match &item {
		Item::Branch { name, .. } => Some(RefTarget { name: name.clone(), tag: false }),
		Item::Remote { remote, name, .. } => {
			Some(RefTarget { name: format!("{remote}/{name}"), tag: false })
		},
		Item::Tag { name, .. } => Some(RefTarget { name: name.clone(), tag: true }),
		_ => None,
	};
	if let Some(target) = target
		&& let Some(origin) = origin(app)
	{
		refdrag::attach(app, &origin, el, &target);
	}
	let k = item.clone();
	app.ui.on(el, EventKind::Click, move |app: &mut Tern, _| {
		if refdrag::swallow_click(app) {
			return;
		}
		click(app, &k);
	});
	let k = item.clone();
	app.ui
		.on(el, EventKind::DblClick, move |app: &mut Tern, _| double(app, &k));
	app.ui
		.on(el, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
			if ev.button == PointerButton::Secondary
				|| (ev.button == PointerButton::Primary && ev.mods.secondary)
			{
				context(app, &item, ev.x, ev.y);
				ev.prevent();
				ev.stop();
			}
		});
}

/// A plain click: folders and remotes toggle, refs jump to their commit in
/// a git block, stashes open in its inspector, worktrees and submodules
/// open in git blocks of their own.
fn click(app: &mut Tern, item: &Item) {
	if let Item::Folder { key, .. } = item {
		app.git.refs.closed.toggle(key);
		sync(app);
		return;
	}
	let Some(root) = app.git.refs.root.clone() else {
		return;
	};
	match item {
		Item::Folder { .. } => {},
		Item::Branch { target, .. } | Item::Remote { target, .. } | Item::Tag { target, .. } => {
			if super::reveal(app, &root).is_none() {
				return;
			}
			app.session.repos.with(&root, |repo, _| {
				repo.close_file();
				repo.jump(target);
			});
			app.render();
		},
		Item::Stash { target, .. } => {
			if super::reveal(app, &root).is_none() {
				return;
			}
			app.session
				.repos
				.with(&root, |repo, _| repo.inspect(target));
			app.render();
		},
		Item::Worktree { path, .. } => go(app, &root, root.at(path.clone())),
		Item::Submodule { path } => {
			let to = stencil_files::proto::join(&root.root, path.as_bytes());
			go(app, &root, root.at(to));
		},
	}
}

/// Shows the repository at `to` (a worktree or submodule of `from`'s, on
/// its host): the tab's git block on `from` goes there in place (its Back
/// returns), else a block on it opens.
fn go(app: &mut Tern, from: &Place, to: Place) {
	if let Some(id) = super::block_for(app, from) {
		super::navigate(app, id, &to);
	} else {
		super::reveal(app, &to);
		app.render();
	}
}

/// A double click checks the ref out (applies a stash).
fn double(app: &mut Tern, item: &Item) {
	let Some(origin) = origin(app) else {
		return;
	};
	let op = match item {
		Item::Branch { name, .. } => Op::Checkout(name.clone()),
		Item::Remote { remote, name, .. } => Op::Checkout(format!("{remote}/{name}")),
		Item::Tag { name, .. } => Op::CheckoutDetached(name.clone()),
		Item::Stash { index, .. } => Op::StashApply(*index),
		_ => return,
	};
	super::run(app, &origin, op);
	app.render();
}

/// Right-click: the ref's menu.
fn context(app: &mut Tern, item: &Item, x: f32, y: f32) {
	let Some(origin) = origin(app) else {
		return;
	};
	match item {
		Item::Branch { name, .. } => menus::branch(app, &origin, name, None, x, y),
		Item::Remote { remote, name, .. } => menus::branch(app, &origin, name, Some(remote), x, y),
		Item::Tag { name, .. } => menus::tag(app, &origin, name, x, y),
		Item::Stash { index, .. } => menus::stash(app, &origin, *index, x, y),
		Item::Folder { key, .. } if key.starts_with("b:") => {
			menus::branch_folder(app, &origin, &key[2..], x, y);
		},
		Item::Folder { key, .. } if key.starts_with("r:") => {
			let remote = key[2..].to_owned();
			let items = vec![
				stencil_kit::MenuItem::new(tr!(
					"git.refs.fetch_remote",
					remote = stencil_i18n::Arg::display(&remote)
				))
				.lead(Icon::Fetch)
				.on_click({
					let origin = origin.clone();
					move |app: &mut Tern| {
						app.session.repos.fetch(&origin.root);
						app.render();
					}
				}),
				stencil_kit::MenuItem::new(tr!("git.refs.open_on_the_web"))
					.lead(Icon::Globe)
					.on_click({
						let (origin, remote) = (origin.clone(), remote.clone());
						move |app: &mut Tern| menus::open_remote(app, &origin, &remote)
					}),
				stencil_kit::MenuItem::new(tr!("git.refs.copy_url"))
					.lead(Icon::Copy)
					.on_click({
						let (root, remote) = (origin.root.clone(), remote.clone());
						move |app: &mut Tern| {
							let url = app.session.repos.get(&root).and_then(|r| {
								r.snap
									.remotes
									.iter()
									.find(|x| x.name == remote)
									.map(|x| x.url.clone())
							});
							if let Some(url) = url {
								menus::copy(app, &url);
							}
						}
					}),
				stencil_kit::MenuItem::separator(),
				stencil_kit::MenuItem::new(tr!(
					"git.refs.remove_remote",
					remote = stencil_i18n::Arg::display(&remote)
				))
				.lead(Icon::Trash)
				.on_click(move |app: &mut Tern| {
					super::dialog::open(app, &origin, Form::Confirm {
						title:  tr!(
							"git.refs.remove_remote_remote",
							remote = stencil_i18n::Arg::display(&remote)
						),
						body:   tr!("git.refs.its_remote_tracking_branches_are_deleted").into_owned(),
						action: tr!("git.refs.remove").into_owned(),
						danger: true,
						op:     Op::RemoveRemote(remote.clone()),
					});
				}),
			];
			menus::open_at(app, x, y, items);
		},
		_ => {},
	}
}

/// Syncs the operation card and the branch footer.
fn sync_chrome(app: &mut Tern, c: &Chrome) {
	let Some(n) = &app.git.refs.nodes else {
		return;
	};
	let (op, card) = (n.op, n.card);
	let ui = &mut app.ui;

	ui.clear_children(op);
	if let Some((kind, conflicts)) = &c.op {
		let r = ui!(ui, op =>
			<div class="op-card">
				<div class="sc-title"><i:warn/>{tr!("git.refs.value_in_progress", value = super::fmt::capitalize(&kind.label()))}</div>
				<ul ref=list/>
				<div class="row">
					<button class="btn sm" on:click={|app: &mut Tern, _| finish(app, Op::Abort)}>{tr!("git.refs.abort")}</button>
					<button class="btn sm on" on:click={|app: &mut Tern, _| finish(app, Op::Continue)}>{tr!("git.refs.continue")}</button>
				</div>
			</div>
		);
		if conflicts.is_empty() {
			ui.style(r.list).set(P::Display, K::None);
		}
		for path in conflicts.iter().take(6) {
			ui!(ui, r.list => <li>{path.clone()}</li>);
		}
		if conflicts.len() > 6 {
			ui!(ui, r.list => <li>{tr!("git.refs.count_more", count = conflicts.len() - 6)}</li>);
		}
	}

	ui.clear_children(card);
	if c.card.is_some() {
		ui.style(card).clear(P::Display);
	} else {
		ui.style(card).set(P::Display, K::None);
	}
	let Some(k) = &c.card else {
		return;
	};
	let (n, more) = c.commits;
	let commits = if more {
		tr!("git.refs.n_commits", n = n)
	} else {
		tr!("git.refs.count_plural_one_commit_other_commits", count = n)
	};
	let base = match &k.upstream {
		_ if k.detached => tr!("git.refs.detached_head"),
		Some(upstream) => std::borrow::Cow::Borrowed(upstream.as_str()),
		None => tr!("git.refs.no_upstream"),
	};
	let detail = format!("{base} · {commits}");
	let fetched = k.fetched.map_or_default(|t| {
		tr!(
			"git.refs.fetched_value",
			value = stencil_time::ago(fmt::now(), t, stencil_time::Format::COMPACT)
		)
	});
	let ab_title = tr!(
		"git.refs.value_ahead_value2_behind_fetched",
		value = k.ab.0,
		value2 = k.ab.1,
		fetched = &fetched
	);
	let r = ui!(ui, card =>
		<div class="gb-branch-body" style="display:contents">
			<div class="r1" class:detached={k.detached} title={k.head.clone()}>
				if k.detached { <i:commit/> } else { <i:branch/> }
				<span class="nm">{k.head.clone()}</span>
				if !k.detached {
					<span class="ab" title={ab_title}><span>{format!("↑{}", k.ab.0)}</span><span>{format!("↓{}", k.ab.1)}</span></span>
				}
			</div>
			<div class="r2" title={detail.clone()}>{detail}</div>
			<div ref=run class="run"/>
		</div>
	);
	let running = k
		.running
		.first()
		.map(|label| std::borrow::Cow::Borrowed(label.as_str()))
		.or_else(|| k.loading.then(|| tr!("git.refs.loading")));
	if let Some(label) = running {
		Component::mount(StatusDot::new(DotState::Live), ui, r.run);
		ui!(ui, r.run => <span class="lbl">{label}</span>);
	} else {
		ui.remove(r.run);
	}
}

/// The operation card's Abort / Continue.
fn finish(app: &mut Tern, op: Op) {
	if let Some(origin) = origin(app) {
		super::run(app, &origin, op);
		app.render();
	}
}

#[cfg(test)]
mod tests {
	use std::cmp::Ordering;

	use super::{Item, Keys, Meta, Row, fold_line, nest, stash_label, version_cmp};

	fn leaf(name: &&str, label: String, depth: u8) -> Row {
		Row {
			item: Item::Tag { name: (*name).to_owned(), target: String::new() },
			dim: String::new(),
			label,
			depth,
			meta: Meta::None,
			cur: false,
		}
	}

	fn labels(rows: &[Row]) -> Vec<(String, u8)> {
		rows.iter().map(|r| (r.label.clone(), r.depth)).collect()
	}

	#[test]
	fn names_nest_into_folders_and_closed_folders_hide_children() {
		let names = ["a", "feat/x", "feat/y/z", "main"];
		let items: Vec<&&str> = names.iter().collect();
		let mut out = Vec::new();
		let keys = Keys::default();
		nest(&items, |n: &&str| *n, "b:", "", 0, &mut keys.probe(), &mut out, &leaf);
		assert_eq!(labels(&out), [
			("a".into(), 0),
			("feat".into(), 0),
			("x".into(), 1),
			("y".into(), 1),
			("z".into(), 2),
			("main".into(), 0)
		]);
		let closed = Keys::from_iter([String::from("b:feat")]);
		let mut out = Vec::new();
		nest(&items, |n: &&str| *n, "b:", "", 0, &mut closed.probe(), &mut out, &leaf);
		assert_eq!(labels(&out), [("a".into(), 0), ("feat".into(), 0), ("main".into(), 0)]);
		assert!(matches!(&out[1].item, Item::Folder { closed: true, .. }));
		assert_eq!(out[1].meta, Meta::Text(String::from("2")), "the folder counts its branches");
	}

	#[test]
	fn stash_labels_drop_the_branch_prefix() {
		assert_eq!(stash_label("On main: fix later"), "fix later");
		assert_eq!(stash_label("WIP on feature/x: 1a2b3c4 subject"), "subject");
		assert_eq!(stash_label("custom: kept"), "custom: kept");
	}

	#[test]
	fn tags_order_by_version_with_prereleases_before_releases() {
		let mut tags = vec!["v0.9.0", "v1.0.0", "v0.10.0", "v1.0.0-rc1", "v1.1.0", "v1.0.0-rc2"];
		tags.sort_by(|a, b| version_cmp(b, a));
		assert_eq!(tags, ["v1.1.0", "v1.0.0", "v1.0.0-rc2", "v1.0.0-rc1", "v0.10.0", "v0.9.0"]);
		assert_eq!(version_cmp("v01", "v1"), Ordering::Equal);
	}

	#[test]
	fn empty_kinds_fold_into_one_line() {
		let (t, f) = (true, false);
		assert_eq!(fold_line([t, t, t, f, f, f]), "No stashes, worktrees or submodules");
		assert_eq!(fold_line([t, f, t, t, t, t]), "No remotes");
		assert_eq!(fold_line([t; 6]), "");
	}
}
