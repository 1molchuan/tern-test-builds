//! The sidebar: the workspace rows, the ref groups and the repository card.
//!
//! From the top: a branch filter, the workspace rows (history, changes,
//! terminal), the ref groups (branches and remotes as folder trees, tags,
//! stashes, worktrees, submodules), an in-progress-operation card and the
//! repository side-card; collapsed, the icon rail with counts.
//!
//! Rows: click jumps to the ref's commit, double-click checks it out,
//! right-click (or ⌃-click) opens its menu, and branches and tags drag onto
//! each other ([`super::refdrag`]). Groups rebuild only when their rows
//! change.

use rustc_hash::FxHashSet;
use stencil_git::{
	model::{Branch, Head, Oid, OperationKind, SubmoduleState, short},
	ops::Op,
};
use stencil_icons::Icon;
use stencil_kit::{DotState, NavGroup, NavGroupHandle, StatusDot};
use stencil_ui::{Event, EventKind, NodeId, PointerButton, ui};

use super::{Kraken, dialog::Form, fmt, menus, menus::RefTarget, refdrag};
use crate::session::repo::Selection;

/// The ref groups in sidebar order.
const GROUPS: [(&str, &str, Icon); 6] = [
	("branches", "Branches", Icon::Branch),
	("remotes", "Remotes", Icon::Globe),
	("tags", "Tags", Icon::Tag),
	("stashes", "Stashes", Icon::Stash),
	("worktrees", "Worktrees", Icon::Layers),
	("submodules", "Submodules", Icon::Box),
];

/// Mounted sidebar refs and tree state.
#[derive(Default)]
pub struct Sidebar {
	/// The filter `<input>`.
	filter:    NodeId,
	/// `.side-filter`.
	filter_bx: NodeId,
	/// Workspace group.
	workspace: NodeId,
	/// History row.
	history:   NodeId,
	/// Changes row.
	changes:   NodeId,
	/// Terminal row.
	terminal:  NodeId,
	/// Recent repositories group (welcome tabs).
	recent:    Option<NavGroupHandle>,
	/// The ref groups ([`GROUPS`] order).
	groups:    Vec<NavGroupHandle>,
	/// `.op-card` host.
	op:        NodeId,
	/// `.side-card` host.
	card:      NodeId,
	/// Rail buttons: workspace (3) then groups (6).
	rail:      Vec<NodeId>,
	/// Collapsed folder keys (`b:feature`, `r:origin`, `r:origin/fix`).
	closed:    FxHashSet<String>,
	/// The filter text.
	query:     String,
	/// What each group last showed.
	shown:     Vec<Vec<Row>>,
	/// What the chrome (workspace rows, cards, rail) last showed.
	chrome:    Option<Chrome>,
	/// Recents last shown (welcome tabs).
	recents:   Option<Vec<(String, String)>>,
}

/// One sidebar row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
	/// What it is.
	kind:  Kind,
	/// Label text.
	label: String,
	/// Nesting depth.
	depth: u8,
	/// Trailing meta.
	meta:  Meta,
	/// Checked out (branches) or current (worktrees).
	cur:   bool,
}

/// What a row stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
	/// A collapsible folder (`key` in [`Sidebar::closed`]).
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
	/// A linked worktree.
	Worktree {
		/// Its root.
		path: std::path::PathBuf,
	},
	/// A submodule.
	Submodule {
		/// Its path.
		path: String,
	},
	/// A placeholder line (`No tags`).
	Empty,
}

/// A row's trailing meta.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Meta {
	/// Nothing.
	None,
	/// Plain mono text.
	Text(String),
	/// Ahead / behind counts.
	AheadBehind(u32, u32),
	/// Upstream gone.
	Gone,
}

/// Workspace rows, cards and rail state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Chrome {
	/// Commits loaded (and whether more exist).
	commits:  (usize, bool),
	/// Changed paths.
	changes:  usize,
	/// Terminal running / open.
	terminal: (bool, bool),
	/// Which workspace row is on: 0 history, 1 changes.
	on:       Option<usize>,
	/// The side-card.
	card:     Option<Card>,
	/// The in-progress operation: kind and conflicts.
	op:       Option<(OperationKind, Vec<String>)>,
	/// Group counts for the rail.
	counts:   Vec<usize>,
	/// A repository is open.
	repo:     bool,
}

/// The repository side-card.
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
	/// Staged / unstaged counts.
	changes:  (usize, usize),
	/// Operations in flight.
	running:  Vec<String>,
	/// Unix seconds of the last fetch.
	fetched:  Option<i64>,
	/// Still loading.
	loading:  bool,
}

/// Mounts the filter, groups, cards and rail.
pub fn mount(app: &mut Kraken) {
	let side = app.regions.sidebar;
	let ui = &mut app.ui;
	let f = ui!(ui, side =>
		<label class="side-filter">
			<i:funnel/>
			<input ref=input placeholder="Filter branches and tags" autocomplete="off" spellcheck="false"
				on:input={|app: &mut Kraken, ev| {
					app.sidebar.query = app.ui.input_value(ev.target).to_owned();
					sync(app);
				}}
				on:keydown={|app: &mut Kraken, ev| {
					if ev.key == Some(stencil_ui::Key::Escape) {
						clear_filter(app);
						ev.stop();
					}
				}}/>
			<button class="x" aria-label="Clear filter" on:click={|app: &mut Kraken, _| clear_filter(app)}><i:x/></button>
		</label>
	);
	let ws = ui!(ui, side =>
		<div class="nav-group g-workspace">
			<div class="nav-items"><div ref=items>
				<button ref=history class="nav-row" on:click={|app: &mut Kraken, _| show_history(app)}>
					<i:history/><span class="lbl">"History"</span><span class="meta"/>
				</button>
				<button ref=changes class="nav-row" on:click={|app: &mut Kraken, _| show_changes(app)}>
					<i:diff/><span class="lbl">"Changes"</span><span class="meta"/>
				</button>
				<button ref=terminal class="nav-row" on:click={|app: &mut Kraken, _| {
					app.session.toggle_terminal();
					app.render();
				}}>
					<i:terminal/><span class="lbl">"Terminal"</span><span class="meta status"/>
				</button>
			</div></div>
		</div>
	);
	let op = ui!(ui, side => <div class="op-host" style="display:contents"/>).root;
	let mut groups = Vec::new();
	for (key, label, _) in GROUPS {
		let mut group = NavGroup::<Kraken>::default().key(key).label(label);
		group = match key {
			"branches" => group
				.action((Icon::Plus, "New branch", "New branch  ⌘B"))
				.on_action(super::topbar::new_branch),
			"remotes" => group
				.action((Icon::Plus, "Add remote", "Add remote"))
				.on_action(|app: &mut Kraken| super::dialog::open(app, Form::AddRemote)),
			"tags" => group.action((Icon::Plus, "New tag", "New tag at HEAD")).on_action(|app: &mut Kraken| {
				let at = app.session.repo().and_then(|r| r.sel.commit().map(str::to_owned).or_else(|| r.snap.head.oid().map(str::to_owned)));
				if let Some(at) = at {
					super::dialog::open(app, Form::CreateTag { at });
				}
			}),
			"stashes" => group
				.action((Icon::Plus, "Stash changes", "Stash changes"))
				.on_action(|app: &mut Kraken| super::dialog::open(app, Form::Stash)),
			_ => group,
		};
		let handle = stencil_ui::Component::mount(group, ui, side);
		groups.push(handle);
	}
	let foot = ui!(ui, side => <div class="side-foot"><div ref=card class="side-card"/></div>);
	let rail = mount_rail(app);
	app.sidebar = Sidebar {
		filter: f.input,
		filter_bx: f.root,
		workspace: ws.root,
		history: ws.history,
		changes: ws.changes,
		terminal: ws.terminal,
		recent: None,
		shown: vec![Vec::new(); groups.len()],
		groups,
		op,
		card: foot.card,
		rail,
		closed: FxHashSet::default(),
		query: String::new(),
		chrome: None,
		recents: None,
	};
	let _ = ws.items;
}

/// Mounts the rail buttons; returns them in order.
fn mount_rail(app: &mut Kraken) -> Vec<NodeId> {
	let rail = app.regions.rail;
	let ui = &mut app.ui;
	let mut buttons = Vec::new();
	let workspace: [RailButton; 3] = [
		(Icon::History, "History", show_history),
		(Icon::Diff, "Changes", show_changes),
		(Icon::Terminal, "Terminal", |app| {
			app.session.toggle_terminal();
			app.render();
		}),
	];
	for (icon, label, action) in workspace {
		let b = ui!(ui, rail =>
			<button class="icon-btn" aria-label={label} title={label} on:click={move |app: &mut Kraken, _| action(app)}>{icon}</button>
		)
		.root;
		buttons.push(b);
	}
	ui!(ui, rail => <i class="sep"/>);
	for (i, (_, label, icon)) in GROUPS.into_iter().enumerate() {
		let b = ui!(ui, rail =>
			<button class="icon-btn" aria-label={label} title={label}
				on:click={move |app: &mut Kraken, _| expand_to(app, i)}>{icon}</button>
		)
		.root;
		buttons.push(b);
	}
	buttons
}

/// A workspace rail button: icon, label and action.
type RailButton = (Icon, &'static str, fn(&mut Kraken));

/// Expands the sidebar and scrolls group `index` into view.
fn expand_to(app: &mut Kraken, index: usize) {
	app.session.settings.sidebar_collapsed = false;
	app.session.save_settings();
	app.render();
	if let Some(group) = app.sidebar.groups.get(index).copied() {
		group.set_collapsed(&mut app.ui, false);
		app.ui.scroll_into_view(group.root, stencil_ui::ScrollBlock::Start);
	}
}

/// Empties the filter.
fn clear_filter(app: &mut Kraken) {
	app.sidebar.query.clear();
	let input = app.sidebar.filter;
	app.ui.set_input_value(input, "");
	sync(app);
}

/// Shows the graph (closes preferences, the diff and the inspector's WIP).
fn show_history(app: &mut Kraken) {
	super::prefs::close(app);
	app.session.with_repo(|repo, _| {
		repo.close_file();
		if repo.sel == Selection::Wip {
			repo.clear_selection();
		}
	});
	app.render();
}

/// Selects the working tree.
fn show_changes(app: &mut Kraken) {
	super::prefs::close(app);
	app.session.with_repo(|repo, _| repo.select_wip());
	app.render();
}

// ------------------------------------------------------------------ models

/// Every group's rows for the active repository and filter.
fn rows(app: &Kraken) -> Vec<Vec<Row>> {
	let Some(repo) = app.session.repo() else {
		return vec![Vec::new(); GROUPS.len()];
	};
	let snap = &repo.snap;
	let q = app.sidebar.query.trim().to_lowercase();
	let keep = |name: &str| q.is_empty() || name.to_lowercase().contains(&q);
	let closed = &app.sidebar.closed;
	let current = snap.head.branch();

	let locals: Vec<&Branch> = snap.branches.iter().filter(|b| b.remote.is_none() && keep(&b.name)).collect();
	let mut branches = Vec::new();
	tree(&locals, |b| b.name.as_str(), "b:", 0, closed, !q.is_empty(), &mut branches, &|b, label, depth| Row {
		kind: Kind::Branch { name: b.name.clone(), target: b.target.clone() },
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
	});
	empty(&mut branches, "No branches");

	let mut remotes = Vec::new();
	for remote in &snap.remotes {
		let list: Vec<&Branch> = snap
			.branches
			.iter()
			.filter(|b| b.remote.as_deref() == Some(&remote.name) && !b.name.ends_with("/HEAD") && keep(&b.name))
			.collect();
		if list.is_empty() && !q.is_empty() {
			continue;
		}
		let key = format!("r:{}", remote.name);
		let is_closed = closed.contains(&key) && q.is_empty();
		remotes.push(Row {
			kind: Kind::Folder { key: key.clone(), closed: is_closed },
			label: remote.name.clone(),
			depth: 0,
			meta: Meta::Text(list.len().to_string()),
			cur: false,
		});
		if is_closed {
			continue;
		}
		tree(&list, Branch::short, &format!("{key}/"), 1, closed, !q.is_empty(), &mut remotes, &|b, label, depth| Row {
			kind: Kind::Remote {
				remote: b.remote.clone().unwrap_or_default(),
				name:   b.short().to_owned(),
				target: b.target.clone(),
			},
			label,
			depth,
			meta: Meta::None,
			cur: false,
		});
	}
	empty(&mut remotes, "No remotes");

	let mut tags: Vec<Row> = snap
		.tags
		.iter()
		.filter(|t| keep(&t.name))
		.map(|t| Row {
			kind:  Kind::Tag { name: t.name.clone(), target: t.target.clone() },
			label: t.name.clone(),
			depth: 0,
			meta:  Meta::Text(short(&t.target).to_owned()),
			cur:   false,
		})
		.collect();
	empty(&mut tags, "No tags");

	let now = fmt::now();
	let mut stashes: Vec<Row> = snap
		.stashes
		.iter()
		.map(|s| Row {
			kind:  Kind::Stash { index: s.index, target: s.target.clone() },
			label: stash_label(&s.message),
			depth: 0,
			meta:  Meta::Text(fmt::ago(s.time, now)),
			cur:   false,
		})
		.collect();
	empty(&mut stashes, "No stashes");

	let mut worktrees: Vec<Row> = snap
		.worktrees
		.iter()
		.map(|w| Row {
			kind:  Kind::Worktree { path: w.path.clone() },
			label: w.name.clone(),
			depth: 0,
			meta:  Meta::Text(match (&w.branch, w.changes) {
				(Some(b), 0) => b.clone(),
				(Some(b), n) => format!("{b} · {n}"),
				(None, 0) => String::from("detached"),
				(None, n) => format!("detached · {n}"),
			}),
			cur:   false,
		})
		.collect();
	empty(&mut worktrees, "No linked worktrees");

	let mut submodules: Vec<Row> = snap
		.submodules
		.iter()
		.map(|s| Row {
			kind:  Kind::Submodule { path: s.path.clone() },
			label: s.path.clone(),
			depth: 0,
			meta:  Meta::Text(
				match s.state {
					SubmoduleState::Current => short(&s.oid),
					SubmoduleState::Uninitialized => "not initialized",
					SubmoduleState::Modified => "modified",
					SubmoduleState::Conflicted => "conflicted",
				}
				.to_owned(),
			),
			cur:   false,
		})
		.collect();
	empty(&mut submodules, "No submodules");

	vec![branches, remotes, tags, stashes, worktrees, submodules]
}

/// Appends a placeholder row when `rows` is empty.
fn empty(rows: &mut Vec<Row>, label: &str) {
	if rows.is_empty() {
		rows.push(Row { kind: Kind::Empty, label: label.to_owned(), depth: 0, meta: Meta::None, cur: false });
	}
}

/// A stash message without git's `WIP on <branch>:` / `On <branch>:`
/// boilerplate when there is a real message.
fn stash_label(message: &str) -> String {
	message
		.split_once(": ")
		.filter(|(head, rest)| head.starts_with("On ") && !rest.is_empty())
		.map_or_else(|| message.to_owned(), |(_, rest)| rest.to_owned())
}

/// Appends `items` as a folder tree on `/` (flat when `flat`): folders
/// keyed `prefix + path`, leaves built by `leaf(item, label, depth)`.
#[allow(clippy::too_many_arguments, reason = "a private recursive builder")]
fn tree<T>(
	items: &[&T],
	name: fn(&T) -> &str,
	prefix: &str,
	depth: u8,
	closed: &FxHashSet<String>,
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
	closed: &FxHashSet<String>,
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
				let key = format!("{prefix}{path}{folder}");
				let is_closed = closed.contains(&key);
				out.push(Row {
					kind:  Kind::Folder { key, closed: is_closed },
					label: folder.to_owned(),
					depth,
					meta:  Meta::Text((end - i).to_string()),
					cur:   false,
				});
				if !is_closed {
					nest(&items[i..end], name, prefix, &sub, depth + 1, closed, out, leaf);
				}
				i = end;
			},
		}
	}
}

/// Workspace, cards and rail state.
fn chrome(app: &Kraken) -> Chrome {
	let tab = app.session.tab();
	let Some(repo) = tab.repo.as_ref() else {
		return Chrome {
			commits:  (0, false),
			changes:  0,
			terminal: (tab.term.is_some(), tab.term_open),
			on:       None,
			card:     None,
			op:       None,
			counts:   vec![0; GROUPS.len()],
			repo:     false,
		};
	};
	let snap = &repo.snap;
	let current = snap.branches.iter().find(|b| b.current);
	let (head, detached) = match &snap.head {
		Head::Branch { name, .. } => (name.clone(), false),
		Head::Detached { oid } => (short(oid).to_owned(), true),
	};
	let on = if super::prefs::is_open(app) {
		None
	} else if repo.sel == Selection::Wip {
		Some(1)
	} else {
		Some(0)
	};
	Chrome {
		commits: (snap.commits.len(), snap.has_more),
		changes: snap.working.files.len(),
		terminal: (tab.term.is_some(), tab.term_open),
		on,
		card: Some(Card {
			head,
			detached,
			upstream: current.and_then(|b| b.upstream.clone()),
			ab: current.map_or((0, 0), |b| (b.ahead, b.behind)),
			changes: (snap.working.staged().count(), snap.working.unstaged().count()),
			running: repo.running.iter().map(|p| p.label.clone()).collect(),
			fetched: repo.last_fetch,
			loading: !repo.ready,
		}),
		op: snap.operation.as_ref().map(|o| (o.kind, o.conflicts.clone())),
		counts: vec![
			snap.branches.iter().filter(|b| b.remote.is_none()).count(),
			snap.branches.iter().filter(|b| b.remote.is_some() && !b.name.ends_with("/HEAD")).count(),
			snap.tags.len(),
			snap.stashes.len(),
			snap.worktrees.len(),
			snap.submodules.len(),
		],
		repo: true,
	}
}

// -------------------------------------------------------------------- sync

/// Rebuilds whatever changed.
pub fn sync(app: &mut Kraken) {
	let has_query = !app.sidebar.query.is_empty();
	app.ui.toggle_class(app.sidebar.filter_bx, "has", has_query);
	sync_recent(app);
	let next = rows(app);
	for (i, rows) in next.into_iter().enumerate() {
		if app.sidebar.shown[i] == rows {
			continue;
		}
		let group = app.sidebar.groups[i];
		app.ui.clear_children(group.items);
		for row in &rows {
			mount_row(app, group.items, row);
		}
		app.sidebar.shown[i] = rows;
	}
	let next = chrome(app);
	if app.sidebar.chrome.as_ref() == Some(&next) {
		return;
	}
	sync_chrome(app, &next);
	app.sidebar.chrome = Some(next);
}

/// Shows the recent repositories on welcome tabs (hiding the ref groups).
fn sync_recent(app: &mut Kraken) {
	let welcome = app.session.repo().is_none();
	let recents: Option<Vec<(String, String)>> = welcome.then(|| {
		app.session
			.settings
			.recent
			.iter()
			.take(12)
			.map(|r| (r.name.clone(), r.path.display().to_string()))
			.collect()
	});
	for group in &app.sidebar.groups {
		app.ui.set_style_prop(group.root, "display", if welcome { "none" } else { "" });
	}
	app.ui.set_style_prop(app.sidebar.filter_bx, "display", if welcome { "none" } else { "" });
	if recents == app.sidebar.recents {
		return;
	}
	if let Some(group) = app.sidebar.recent.take() {
		app.ui.remove(group.root);
	}
	if let Some(list) = &recents {
		let side = app.regions.sidebar;
		let group = stencil_ui::Component::mount(NavGroup::<Kraken>::default().key("recent").label("Recent"), &mut app.ui, side);
		app.ui.insert_before(side, group.root, Some(app.sidebar.op));
		group.set_count(&mut app.ui, list.len());
		for (name, path) in list {
			let p = std::path::PathBuf::from(path);
			let (dir, _) = fmt::split_path(path);
			ui!(&mut app.ui, group.items =>
				<button class="nav-row" title={path.clone()} on:click={move |app: &mut Kraken, _| super::welcome::open_path(app, &p)}>
					<i:folder/><span class="lbl">{name.clone()}</span><span class="meta">{short_dir(dir)}</span>
				</button>
			);
		}
		app.sidebar.recent = Some(group);
	}
	app.sidebar.recents = recents;
}

/// The last directory segment of `dir` (`…/work/`), for recent rows.
fn short_dir(dir: &str) -> String {
	let trimmed = dir.trim_end_matches('/');
	trimmed.rsplit('/').next().map_or_else(String::new, |d| format!("{d}/"))
}

/// Mounts one row into `items`.
fn mount_row(app: &mut Kraken, items: NodeId, row: &Row) {
	let ui = &mut app.ui;
	if row.kind == Kind::Empty {
		ui!(ui, items => <div class="nav-empty">{row.label.clone()}</div>);
		return;
	}
	let icon = match &row.kind {
		Kind::Folder { .. } => Icon::Folder,
		Kind::Branch { .. } if row.cur => Icon::Check,
		Kind::Branch { .. } => Icon::Branch,
		Kind::Remote { .. } => Icon::Branch,
		Kind::Tag { .. } => Icon::Tag,
		Kind::Stash { .. } => Icon::Stash,
		Kind::Worktree { .. } => Icon::Layers,
		Kind::Submodule { .. } => Icon::Box,
		Kind::Empty => Icon::Info,
	};
	let folder = matches!(row.kind, Kind::Folder { .. });
	let closed = matches!(row.kind, Kind::Folder { closed: true, .. });
	let r = ui!(ui, items =>
		<button ref=el class="nav-row" class:cur={row.cur} class:folder={folder} class:closed={closed}>
			if folder { <i:chev class="fchev"/> }
			{icon}
			<span class="lbl">{row.label.clone()}</span>
			<span ref=meta class="meta"/>
		</button>
	);
	if row.depth > 0 {
		ui.add_class(r.el, &format!("depth-{}", row.depth.min(4)));
	}
	match &row.meta {
		Meta::None => {},
		Meta::Text(t) => ui.set_text(r.meta, t),
		Meta::Gone => {
			ui!(ui, r.meta => <span class="gone">"gone"</span>);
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
	let el = r.el;
	let kind = row.kind.clone();
	match &kind {
		Kind::Branch { name, .. } => refdrag::attach(app, el, &RefTarget { name: name.clone(), tag: false }),
		Kind::Remote { remote, name, .. } => {
			refdrag::attach(app, el, &RefTarget { name: format!("{remote}/{name}"), tag: false });
		},
		Kind::Tag { name, .. } => refdrag::attach(app, el, &RefTarget { name: name.clone(), tag: true }),
		_ => {},
	}
	let k = kind.clone();
	app.ui.on(el, EventKind::Click, move |app: &mut Kraken, _| {
		if refdrag::swallow_click(app) {
			return;
		}
		click(app, &k);
	});
	let k = kind.clone();
	app.ui.on(el, EventKind::DblClick, move |app: &mut Kraken, _| double(app, &k));
	app.ui.on(el, EventKind::PointerDown, move |app: &mut Kraken, ev: &mut Event| {
		if ev.button == PointerButton::Secondary || (ev.button == PointerButton::Primary && ev.mods.ctrl) {
			context(app, &kind, ev.x, ev.y);
			ev.prevent();
			ev.stop();
		}
	});
}

/// A plain click: folders toggle, refs jump to their commit, worktrees and
/// submodules open as tabs.
fn click(app: &mut Kraken, kind: &Kind) {
	match kind {
		Kind::Folder { key, .. } => {
			if !app.sidebar.closed.remove(key) {
				app.sidebar.closed.insert(key.clone());
			}
			sync(app);
		},
		Kind::Branch { target, .. } | Kind::Remote { target, .. } | Kind::Tag { target, .. } => {
			let target = target.clone();
			super::prefs::close(app);
			app.session.with_repo(|repo, _| {
				repo.close_file();
				repo.jump(&target);
			});
			app.render();
		},
		Kind::Stash { target, .. } => {
			let target = target.clone();
			app.session.with_repo(|repo, _| repo.inspect(&target));
			app.render();
		},
		Kind::Worktree { path } => super::welcome::open_path(app, &path.clone()),
		Kind::Submodule { path } => {
			let abs = app.session.repo().map(|r| r.root.join(path));
			if let Some(abs) = abs {
				super::welcome::open_path(app, &abs);
			}
		},
		Kind::Empty => {},
	}
}

/// A double click checks the ref out.
fn double(app: &mut Kraken, kind: &Kind) {
	let op = match kind {
		Kind::Branch { name, .. } => Op::Checkout(name.clone()),
		Kind::Remote { remote, name, .. } => Op::Checkout(format!("{remote}/{name}")),
		Kind::Tag { name, .. } => Op::CheckoutDetached(name.clone()),
		Kind::Stash { index, .. } => Op::StashApply(*index),
		_ => return,
	};
	app.session.run(op);
	app.render();
}

/// Right-click: the ref's menu.
fn context(app: &mut Kraken, kind: &Kind, x: f32, y: f32) {
	match kind {
		Kind::Branch { name, .. } => menus::branch(app, name, None, x, y),
		Kind::Remote { remote, name, .. } => menus::branch(app, name, Some(remote), x, y),
		Kind::Tag { name, .. } => menus::tag(app, name, x, y),
		Kind::Stash { index, .. } => menus::stash(app, *index, x, y),
		Kind::Folder { key, .. } if key.starts_with("r:") && !key[2..].contains('/') => {
			let remote = key[2..].to_owned();
			let items = vec![
				stencil_kit::MenuItem::new(format!("Fetch {remote}")).lead(Icon::Fetch).on_click(|app: &mut Kraken| {
					app.session.fetch();
					app.render();
				}),
				stencil_kit::MenuItem::new("Copy URL").lead(Icon::Copy).on_click({
					let remote = remote.clone();
					move |app: &mut Kraken| {
						let url = app.session.repo().and_then(|r| r.snap.remotes.iter().find(|x| x.name == remote).map(|x| x.url.clone()));
						if let Some(url) = url {
							menus::copy(app, &url);
						}
					}
				}),
				stencil_kit::MenuItem::separator(),
				stencil_kit::MenuItem::new(format!("Remove {remote}…")).lead(Icon::Trash).on_click(move |app: &mut Kraken| {
					super::dialog::open(app, Form::Confirm {
						title:  format!("Remove remote {remote}?"),
						body:   String::from("Its remote-tracking branches are deleted too."),
						action: String::from("Remove"),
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

/// Syncs the workspace rows, the operation card, the side-card and the rail.
fn sync_chrome(app: &mut Kraken, c: &Chrome) {
	let s = &app.sidebar;
	let (history, changes, terminal, op, card, workspace) = (s.history, s.changes, s.terminal, s.op, s.card, s.workspace);
	let rail = s.rail.clone();
	let ui = &mut app.ui;
	ui.set_style_prop(workspace, "display", if c.repo { "" } else { "none" });
	ui.toggle_class(history, "on", c.on == Some(0));
	ui.toggle_class(changes, "on", c.on == Some(1));
	let meta = |ui: &mut stencil_ui::Ui<Kraken>, row: NodeId| ui.children(row).last().copied();
	if let Some(m) = meta(ui, history) {
		let more = if c.commits.1 { "+" } else { "" };
		ui.set_text(m, &format!("{}{more}", c.commits.0));
	}
	if let Some(m) = meta(ui, changes) {
		ui.clear_children(m);
		if c.changes > 0 {
			let badge = stencil_ui::Component::mount(stencil_kit::Badge::new(&c.changes.to_string()), ui, m);
			ui.add_class(badge.root, "rv-count");
		}
	}
	if let Some(m) = meta(ui, terminal) {
		ui.clear_children(m);
		if c.terminal.0 {
			let state = if c.terminal.1 { DotState::Live } else { DotState::Done };
			stencil_ui::Component::mount(StatusDot::new(state), ui, m);
			ui.append_text(m, if c.terminal.1 { "open" } else { "running" });
		}
	}
	ui.toggle_class(terminal, "on", c.terminal.1);

	ui.clear_children(op);
	if let Some((kind, conflicts)) = &c.op {
		let r = ui!(ui, op =>
			<div class="op-card">
				<div class="sc-title"><i:warn/>{format!("{} in progress", capitalize(kind.as_str()))}</div>
				<ul ref=list/>
				<div class="row">
					<button class="btn sm" on:click={|app: &mut Kraken, _| { app.session.run(Op::Abort); app.render(); }}>"Abort"</button>
					<button class="btn sm on" on:click={|app: &mut Kraken, _| { app.session.run(Op::Continue); app.render(); }}>"Continue"</button>
				</div>
			</div>
		);
		if conflicts.is_empty() {
			ui.set_style_prop(r.list, "display", "none");
		}
		for path in conflicts.iter().take(6) {
			ui!(ui, r.list => <li>{path.clone()}</li>);
		}
		if conflicts.len() > 6 {
			ui!(ui, r.list => <li>{format!("+{} more", conflicts.len() - 6)}</li>);
		}
	}

	ui.clear_children(card);
	ui.set_style_prop(card, "display", if c.card.is_some() { "" } else { "none" });
	if let Some(k) = &c.card {
		let r = ui!(ui, card =>
			<div class="sc-body" style="display:contents">
				<div class="sc-title"><i:branch/><span class="nm">{k.head.clone()}</span><span ref=st class="st"/></div>
				<dl class="sc-grid">
					<dt>"Upstream"</dt><dd>{k.upstream.clone().unwrap_or_else(|| String::from(if k.detached { "detached" } else { "none" }))}</dd>
					<dt>"Ahead · behind"</dt><dd>{format!("{} · {}", k.ab.0, k.ab.1)}</dd>
					<dt>"Staged · unstaged"</dt><dd>{format!("{} · {}", k.changes.0, k.changes.1)}</dd>
					<dt>"Commits"</dt><dd>{format!("{}{}", c.commits.0, if c.commits.1 { "+" } else { "" })}</dd>
				</dl>
			</div>
		);
		if let Some(first) = k.running.first() {
			stencil_ui::Component::mount(StatusDot::new(DotState::Live), ui, r.st);
			ui.append_text(r.st, first);
		} else if k.loading {
			stencil_ui::Component::mount(StatusDot::new(DotState::Live), ui, r.st);
			ui.append_text(r.st, "Loading");
		} else if let Some(t) = k.fetched {
			stencil_ui::Component::mount(StatusDot::new(DotState::Done), ui, r.st);
			ui.append_text(r.st, &format!("fetched {}", fmt::ago(t, fmt::now())));
		}
	}

	let counts: Vec<usize> = [0, c.changes, 0].into_iter().chain(c.counts.iter().copied()).collect();
	for (i, (&button, n)) in rail.iter().zip(counts).enumerate() {
		for child in ui.children(button).to_vec() {
			if ui.has_class(child, "n") {
				ui.remove(child);
			}
		}
		if n > 0 && i != 2 {
			ui!(ui, button => <span class="n" class:warm={i == 1}>{n.to_string()}</span>);
		}
		ui.set_attr(button, "disabled", !c.repo);
	}
}

/// `merge` → `Merge`.
fn capitalize(s: &str) -> String {
	let mut chars = s.chars();
	chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
	use rustc_hash::FxHashSet;

	use super::{Kind, Meta, Row, nest, stash_label};

	fn leaf(name: &&str, label: String, depth: u8) -> Row {
		Row { kind: Kind::Tag { name: (*name).to_owned(), target: String::new() }, label, depth, meta: Meta::None, cur: false }
	}

	fn labels(rows: &[Row]) -> Vec<(String, u8)> {
		rows.iter().map(|r| (r.label.clone(), r.depth)).collect()
	}

	#[test]
	fn names_nest_into_folders_and_closed_folders_hide_children() {
		let names = ["a", "feat/x", "feat/y/z", "main"];
		let items: Vec<&&str> = names.iter().collect();
		let mut out = Vec::new();
		nest(&items, |n: &&str| *n, "b:", "", 0, &FxHashSet::default(), &mut out, &leaf);
		assert_eq!(labels(&out), [
			("a".into(), 0),
			("feat".into(), 0),
			("x".into(), 1),
			("y".into(), 1),
			("z".into(), 2),
			("main".into(), 0)
		]);
		let closed = FxHashSet::from_iter([String::from("b:feat")]);
		let mut out = Vec::new();
		nest(&items, |n: &&str| *n, "b:", "", 0, &closed, &mut out, &leaf);
		assert_eq!(labels(&out), [("a".into(), 0), ("feat".into(), 0), ("main".into(), 0)]);
		assert!(matches!(&out[1].kind, Kind::Folder { closed: true, .. }));
		assert_eq!(out[1].meta, Meta::Text(String::from("3")));
	}

	#[test]
	fn stash_labels_drop_boilerplate_only_for_named_stashes() {
		assert_eq!(stash_label("On main: fix later"), "fix later");
		assert_eq!(stash_label("WIP on main: 1a2b3c4 subject"), "WIP on main: 1a2b3c4 subject");
	}
}
