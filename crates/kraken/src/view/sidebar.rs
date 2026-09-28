//! The sidebar: the kit navigator ([`Navigator`]) over the active
//! repository.
//!
//! Toggles on top, beside the always-visible graph: Changes opens and closes
//! the working tree's sheet (badged with the changed paths) and Terminal the
//! drawer (a dot while a shell runs). Below, one ref kind at a time behind the
//! icon tabs (keys 1–6): branches and remotes as folder trees, tags,
//! stashes, worktrees and submodules, narrowed by the navigator's filter
//! (`/`) and headed by the kind's action. The foot holds an
//! in-progress-operation card and the branch footer (head, ahead/behind,
//! upstream and commit count under a hairline). Collapsed (`[`), the
//! navigator morphs into the icon rail with counts, and the footer becomes
//! the branch button with an ahead/behind pip. Welcome tabs list the recent
//! repositories instead.
//!
//! Rows: click jumps to the ref's commit, double-click checks it out,
//! right-click (or ⌃-click) opens its menu, and branches and tags drag onto
//! each other ([`super::refdrag`]). The list rebuilds only when its rows
//! change; the active kind and the rail persist in the settings.

use rustc_hash::FxHashSet;
use stencil_git::{
	model::{Branch, Head, Oid, OperationKind, SubmoduleState, short},
	ops::Op,
};
use stencil_icons::Icon;
use stencil_kit::{
	DotState, NavKind, NavToggle, Navigator, NavigatorHandle, StatusDot, ToggleMark,
};
use stencil_ui::{Component, Event, EventKind, NodeId, PointerButton, ui};

use super::{Kraken, dialog::Form, fmt, menus, menus::RefTarget, refdrag};
use crate::{session::repo::Selection, settings::SidebarKind};

/// The ref kinds in tab order: kind, label, icon.
const KINDS: [(SidebarKind, &str, Icon); 6] = [
	(SidebarKind::Branches, "Branches", Icon::Branch),
	(SidebarKind::Remotes, "Remotes", Icon::Globe),
	(SidebarKind::Tags, "Tags", Icon::Tag),
	(SidebarKind::Stashes, "Stashes", Icon::Stash),
	(SidebarKind::Worktrees, "Worktrees", Icon::Layers),
	(SidebarKind::Submodules, "Submodules", Icon::Box),
];

/// The mounted navigator and list state.
#[derive(Default)]
pub struct Sidebar {
	/// The navigator ([`mount`]).
	nav:    Option<NavigatorHandle>,
	/// `.op-host` in the foot.
	op:     NodeId,
	/// `.k-branch`, the branch footer.
	card:   NodeId,
	/// Collapsed folder keys (`b:feature`, `r:origin`, `r:origin/fix`).
	closed: FxHashSet<String>,
	/// The filter text.
	query:  String,
	/// What the list last showed.
	shown:  Option<List>,
	/// What the chrome (modes, counts, foot) last showed.
	chrome: Option<Chrome>,
}

/// What the navigator's list shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum List {
	/// The active kind's rows.
	Refs(SidebarKind, Vec<Row>),
	/// Recent repositories on welcome tabs: name and path.
	Recent(Vec<(String, String)>),
}

/// One list row.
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

/// Modes, counts and foot state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Chrome {
	/// Commits loaded (and whether more exist).
	commits:  (usize, bool),
	/// Changed paths.
	changes:  usize,
	/// Terminal running / open.
	terminal: (bool, bool),
	/// The working tree's sheet is open (the working tree is selected).
	wip:      bool,
	/// The branch footer.
	card:     Option<Card>,
	/// The in-progress operation: kind and conflicts.
	op:       Option<(OperationKind, Vec<String>)>,
	/// Ref counts in [`KINDS`] order.
	counts:   [usize; 6],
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

/// Mounts the navigator into `#sidebar` (the panel follows its width) and
/// the foot's operation card and branch footer.
pub fn mount(app: &mut Kraken) {
	let (side, panel) = (app.regions.sidebar, app.regions.panel);
	let s = &app.session.settings;
	let mut nav = Navigator::<Kraken>::default()
		.toggle(NavToggle::new("changes", "Changes", Icon::Diff).keys("W"))
		.toggle(NavToggle::new("terminal", "Terminal", Icon::Terminal).keys("⌃`"))
		.active(s.sidebar_kind.key())
		.collapsed(s.sidebar_collapsed)
		.follow(panel)
		.on_toggle(|app: &mut Kraken, key| {
			if key == "changes" {
				toggle_changes(app);
			} else {
				app.session.toggle_terminal();
				app.render();
			}
		})
		.on_kind(|app: &mut Kraken, key| {
			if let Some(kind) = SidebarKind::from_key(key) {
				app.session.settings.sidebar_kind = kind;
				app.session.save_settings();
			}
			sync(app);
		})
		.on_filter(|app: &mut Kraken, q| {
			q.clone_into(&mut app.sidebar.query);
			sync(app);
		})
		.on_action(|app: &mut Kraken, key| {
			if let Some(kind) = SidebarKind::from_key(key) {
				action(app, kind);
			}
		})
		.on_expand(|app: &mut Kraken| set_collapsed(app, false));
	for (i, (kind, label, icon)) in KINDS.into_iter().enumerate() {
		let k = NavKind::new(kind.key(), label, icon).keys(&(i + 1).to_string());
		nav = nav.kind(match kind {
			SidebarKind::Branches => k.action(Icon::Plus, "New branch", "New branch  ⌘B"),
			SidebarKind::Remotes => k.action(Icon::Plus, "Add remote", "Add remote"),
			SidebarKind::Tags => k.action(Icon::Plus, "New tag", "New tag at HEAD"),
			SidebarKind::Stashes => k.action(Icon::Plus, "Stash changes", "Stash changes"),
			SidebarKind::Worktrees | SidebarKind::Submodules => k,
		});
	}
	let nav = Component::mount(nav, &mut app.ui, side);
	let ui = &mut app.ui;
	let foot = nav.foot;
	let op = ui!(ui, foot => <div class="op-host" style="display:contents"/>).root;
	let card = ui!(ui, foot => <div class="k-branch"/>).root;
	app.sidebar = Sidebar { nav: Some(nav), op, card, ..Sidebar::default() };
}

/// Collapses the navigator to the rail or expands it (persisted).
pub fn set_collapsed(app: &mut Kraken, collapsed: bool) {
	app.session.settings.sidebar_collapsed = collapsed;
	app.session.save_settings();
	app.render();
}

/// Lists ref kind `kind` (keys 1–6), expanding the rail first.
pub fn show_kind(app: &mut Kraken, kind: SidebarKind) {
	let s = &mut app.session.settings;
	s.sidebar_kind = kind;
	s.sidebar_collapsed = false;
	app.session.save_settings();
	app.render();
}

/// `/`: focuses the filter, expanding the rail first.
pub fn focus_filter(app: &mut Kraken) {
	if app.session.settings.sidebar_collapsed {
		set_collapsed(app, false);
	}
	if let Some(nav) = &app.sidebar.nav {
		nav.focus_filter(&mut app.ui);
	}
}

/// The navigator's shape for `state`: the active kind, whether it is
/// collapsed, and the filter.
pub fn state(app: &Kraken) -> serde_json::Value {
	serde_json::json!({
		"kind": app.session.settings.sidebar_kind.key(),
		"collapsed": app.sidebar.nav.as_ref().is_some_and(NavigatorHandle::is_collapsed),
		"filter": app.sidebar.query,
	})
}

/// The active kind's header action.
fn action(app: &mut Kraken, kind: SidebarKind) {
	match kind {
		SidebarKind::Branches => super::topbar::new_branch(app),
		SidebarKind::Remotes => super::dialog::open(app, Form::AddRemote),
		SidebarKind::Tags => {
			let at = app.session.repo().and_then(|r| {
				r.sel
					.commit()
					.map(str::to_owned)
					.or_else(|| r.snap.head.oid().map(str::to_owned))
			});
			if let Some(at) = at {
				super::dialog::open(app, Form::CreateTag { at });
			}
		},
		SidebarKind::Stashes => super::dialog::open(app, Form::Stash),
		SidebarKind::Worktrees | SidebarKind::Submodules => {},
	}
}

/// The Changes toggle: opens the working tree's sheet beside the graph, or
/// closes it.
fn toggle_changes(app: &mut Kraken) {
	super::prefs::close(app);
	app.session.with_repo(|repo, _| {
		if repo.sel == Selection::Wip {
			repo.clear_selection();
		} else {
			repo.select_wip();
		}
	});
	app.render();
}

// ------------------------------------------------------------------ models

/// What the list shows: recent repositories on welcome tabs, else the
/// active kind's rows.
fn list(app: &Kraken, kind: SidebarKind) -> List {
	if app.session.repo().is_none() {
		return List::Recent(
			app.session
				.settings
				.recent
				.iter()
				.take(12)
				.map(|r| (r.name.clone(), r.path.display().to_string()))
				.collect(),
		);
	}
	List::Refs(kind, rows(app, kind))
}

/// Kind `kind`'s rows for the active repository and filter (a placeholder
/// row when there are none).
fn rows(app: &Kraken, kind: SidebarKind) -> Vec<Row> {
	let Some(repo) = app.session.repo() else {
		return Vec::new();
	};
	let snap = &repo.snap;
	let q = app.sidebar.query.trim().to_lowercase();
	let keep = |name: &str| q.is_empty() || name.to_lowercase().contains(&q);
	let closed = &app.sidebar.closed;
	let mut out = Vec::new();
	let (none, plural) = match kind {
		SidebarKind::Branches => {
			let current = snap.head.branch();
			let locals: Vec<&Branch> = snap
				.branches
				.iter()
				.filter(|b| b.remote.is_none() && keep(&b.name))
				.collect();
			tree(
				&locals,
				|b| b.name.as_str(),
				"b:",
				0,
				closed,
				!q.is_empty(),
				&mut out,
				&|b, label, depth| Row {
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
				},
			);
			("No branches", "branches")
		},
		SidebarKind::Remotes => {
			for remote in &snap.remotes {
				let list: Vec<&Branch> = snap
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
				let key = format!("r:{}", remote.name);
				let is_closed = closed.contains(&key) && q.is_empty();
				out.push(Row {
					kind:  Kind::Folder { key: key.clone(), closed: is_closed },
					label: remote.name.clone(),
					depth: 0,
					meta:  Meta::Text(list.len().to_string()),
					cur:   false,
				});
				if is_closed {
					continue;
				}
				tree(
					&list,
					Branch::short,
					&format!("{key}/"),
					1,
					closed,
					!q.is_empty(),
					&mut out,
					&|b, label, depth| Row {
						kind: Kind::Remote {
							remote: b.remote.clone().unwrap_or_default(),
							name:   b.short().to_owned(),
							target: b.target.clone(),
						},
						label,
						depth,
						meta: Meta::None,
						cur: false,
					},
				);
			}
			("No remotes", "remote branches")
		},
		SidebarKind::Tags => {
			out.extend(snap.tags.iter().filter(|t| keep(&t.name)).map(|t| Row {
				kind:  Kind::Tag { name: t.name.clone(), target: t.target.clone() },
				label: t.name.clone(),
				depth: 0,
				meta:  Meta::Text(short(&t.target).to_owned()),
				cur:   false,
			}));
			("No tags", "tags")
		},
		SidebarKind::Stashes => {
			let now = fmt::now();
			out.extend(
				snap
					.stashes
					.iter()
					.map(|s| (s, stash_label(&s.message)))
					.filter(|(_, l)| keep(l))
					.map(|(s, label)| Row {
						kind: Kind::Stash { index: s.index, target: s.target.clone() },
						label,
						depth: 0,
						meta: Meta::Text(fmt::ago(s.time, now)),
						cur: false,
					}),
			);
			("No stashes", "stashes")
		},
		SidebarKind::Worktrees => {
			out.extend(
				snap
					.worktrees
					.iter()
					.filter(|w| keep(&w.name))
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
					}),
			);
			("No linked worktrees", "worktrees")
		},
		SidebarKind::Submodules => {
			out.extend(snap.submodules.iter().filter(|s| keep(&s.path)).map(|s| {
				Row {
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
				}
			}));
			("No submodules", "submodules")
		},
	};
	if out.is_empty() {
		let label = if q.is_empty() {
			none.to_owned()
		} else {
			format!("No {plural} match “{}”", app.sidebar.query.trim())
		};
		out.push(Row { kind: Kind::Empty, label, depth: 0, meta: Meta::None, cur: false });
	}
	out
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
					kind: Kind::Folder { key, closed: is_closed },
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

/// Toggles, counts and foot state.
fn chrome(app: &Kraken) -> Chrome {
	let tab = app.session.tab();
	let Some(repo) = tab.repo.as_ref() else {
		return Chrome {
			commits:  (0, false),
			changes:  0,
			terminal: (tab.term.is_some(), tab.term_open),
			wip:      false,
			card:     None,
			op:       None,
			counts:   [0; 6],
		};
	};
	let snap = &repo.snap;
	let current = snap.branches.iter().find(|b| b.current);
	let (head, detached) = match &snap.head {
		Head::Branch { name, .. } => (name.clone(), false),
		Head::Detached { oid } => (short(oid).to_owned(), true),
	};
	Chrome {
		commits:  (snap.commits.len(), snap.has_more),
		changes:  snap.working.files.len(),
		terminal: (tab.term.is_some(), tab.term_open),
		wip:      repo.sel == Selection::Wip && !super::prefs::is_open(app),
		card:     Some(Card {
			head,
			detached,
			upstream: current.and_then(|b| b.upstream.clone()),
			ab: current.map_or((0, 0), |b| (b.ahead, b.behind)),
			running: repo.running.iter().map(|p| p.label.clone()).collect(),
			fetched: repo.last_fetch,
			loading: !repo.ready,
		}),
		op:       snap
			.operation
			.as_ref()
			.map(|o| (o.kind, o.conflicts.clone())),
		counts:   [
			snap.branches.iter().filter(|b| b.remote.is_none()).count(),
			snap
				.branches
				.iter()
				.filter(|b| b.remote.is_some() && !b.name.ends_with("/HEAD"))
				.count(),
			snap.tags.len(),
			snap.stashes.len(),
			snap.worktrees.len(),
			snap.submodules.len(),
		],
	}
}

// -------------------------------------------------------------------- sync

/// Brings the navigator to the session: kind, shape (morphing), list and
/// chrome, each only when it changed.
pub fn sync(app: &mut Kraken) {
	let Some(nav) = app.sidebar.nav.clone() else {
		return;
	};
	let s = &app.session.settings;
	let (kind, collapsed) = (s.sidebar_kind, s.sidebar_collapsed);
	if nav.kind() != kind.key() {
		nav.set_kind(&mut app.ui, kind.key());
		app.sidebar.query.clear();
	}
	nav.set_collapsed(&mut app.ui, collapsed, true);
	let next = list(app, kind);
	if app.sidebar.shown.as_ref() != Some(&next) {
		mount_list(app, &nav, &next);
		app.sidebar.shown = Some(next);
	}
	let next = chrome(app);
	if app.sidebar.chrome.as_ref() == Some(&next) {
		return;
	}
	sync_chrome(app, &nav, &next);
	app.sidebar.chrome = Some(next);
}

/// Replaces the list's rows.
fn mount_list(app: &mut Kraken, nav: &NavigatorHandle, list: &List) {
	let items = nav.list;
	app.ui.clear_children(items);
	match list {
		List::Recent(recent) => {
			nav.set_idle(&mut app.ui, Some(("Recent", recent.len())));
			if recent.is_empty() {
				ui!(&mut app.ui, items => <div class="nv-empty">"No recent repositories"</div>);
			}
			for (name, path) in recent {
				let p = std::path::PathBuf::from(path);
				let (dir, _) = fmt::split_path(path);
				ui!(&mut app.ui, items =>
					<button class="nav-row" title={path.clone()} on:click={move |app: &mut Kraken, _| super::welcome::open_path(app, &p)}>
						<i:folder/><span class="lbl">{name.clone()}</span><span class="meta">{short_dir(dir)}</span>
					</button>
				);
			}
		},
		List::Refs(_, rows) => {
			nav.set_idle(&mut app.ui, None);
			for row in rows {
				mount_row(app, items, row);
			}
		},
	}
}

/// The last directory segment of `dir` (`…/work/`), for recent rows.
fn short_dir(dir: &str) -> String {
	let trimmed = dir.trim_end_matches('/');
	trimmed
		.rsplit('/')
		.next()
		.map_or_else(String::new, |d| format!("{d}/"))
}

/// Mounts one row into `items`.
fn mount_row(app: &mut Kraken, items: NodeId, row: &Row) {
	let ui = &mut app.ui;
	if row.kind == Kind::Empty {
		ui!(ui, items => <div class="nv-empty">{row.label.clone()}</div>);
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
		Kind::Branch { name, .. } => {
			refdrag::attach(app, el, &RefTarget { name: name.clone(), tag: false });
		},
		Kind::Remote { remote, name, .. } => {
			refdrag::attach(app, el, &RefTarget { name: format!("{remote}/{name}"), tag: false });
		},
		Kind::Tag { name, .. } => {
			refdrag::attach(app, el, &RefTarget { name: name.clone(), tag: true });
		},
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
	app.ui
		.on(el, EventKind::DblClick, move |app: &mut Kraken, _| double(app, &k));
	app.ui
		.on(el, EventKind::PointerDown, move |app: &mut Kraken, ev: &mut Event| {
			if ev.button == PointerButton::Secondary
				|| (ev.button == PointerButton::Primary && ev.mods.ctrl)
			{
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
				stencil_kit::MenuItem::new(format!("Fetch {remote}"))
					.lead(Icon::Fetch)
					.on_click(|app: &mut Kraken| {
						app.session.fetch();
						app.render();
					}),
				stencil_kit::MenuItem::new("Copy URL")
					.lead(Icon::Copy)
					.on_click({
						let remote = remote.clone();
						move |app: &mut Kraken| {
							let url = app.session.repo().and_then(|r| {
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
				stencil_kit::MenuItem::new(format!("Remove {remote}…"))
					.lead(Icon::Trash)
					.on_click(move |app: &mut Kraken| {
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

/// Syncs the toggles, the kind counts, the operation card, the branch
/// footer and its rail button.
fn sync_chrome(app: &mut Kraken, nav: &NavigatorHandle, c: &Chrome) {
	let (op, card) = (app.sidebar.op, app.sidebar.card);
	let ui = &mut app.ui;
	nav.set_pressed(ui, "changes", c.wip);
	nav.set_toggle_mark(
		ui,
		"changes",
		if c.changes > 0 {
			ToggleMark::Count(c.changes)
		} else {
			ToggleMark::None
		},
	);
	// Pressed says the drawer is open; the dot says a shell is running.
	nav.set_pressed(ui, "terminal", c.terminal.1);
	nav.set_toggle_mark(
		ui,
		"terminal",
		if c.terminal.0 {
			ToggleMark::Dot(DotState::Live)
		} else {
			ToggleMark::None
		},
	);
	for ((kind, ..), n) in KINDS.iter().zip(c.counts) {
		nav.set_count(ui, kind.key(), n);
	}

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
	let Some(k) = &c.card else {
		nav.set_foot_mark(ui, Icon::Branch, "No repository", "", false);
		return;
	};
	let (n, more) = c.commits;
	let commits = if more {
		format!("{n}+ commits")
	} else {
		fmt::count(n, "commit", "commits")
	};
	let base = match &k.upstream {
		_ if k.detached => "Detached HEAD",
		Some(upstream) => upstream.as_str(),
		None => "No upstream",
	};
	let detail = format!("{base} · {commits}");
	let fetched = k
		.fetched
		.map(|t| format!(" · fetched {}", fmt::ago(t, fmt::now())))
		.unwrap_or_default();
	let ab_title = format!("{} ahead, {} behind{fetched}", k.ab.0, k.ab.1);
	let r = ui!(ui, card =>
		<div class="k-branch-body" style="display:contents">
			<div class="r1" class:detached={k.detached} title={k.head.clone()}>
				if k.detached { <i:commit/> } else { <i:branch/> }
				<span class="nm">{k.head.clone()}</span>
				if !k.detached {
					<span class="ab" title={ab_title.clone()}><span>{format!("↑{}", k.ab.0)}</span><span>{format!("↓{}", k.ab.1)}</span></span>
				}
			</div>
			<div class="r2" title={detail.clone()}>{detail}</div>
			<div ref=run class="run"/>
		</div>
	);
	let running = k
		.running
		.first()
		.map(String::as_str)
		.or_else(|| k.loading.then_some("Loading"));
	if let Some(label) = running {
		Component::mount(StatusDot::new(DotState::Live), ui, r.run);
		ui!(ui, r.run => <span class="lbl">{label.to_owned()}</span>);
	} else {
		ui.remove(r.run);
	}

	let (ahead, behind) = k.ab;
	let (icon, title) = if k.detached {
		(Icon::Commit, format!("Detached HEAD at {}", k.head))
	} else {
		(Icon::Branch, format!("{} · {ab_title}", k.head))
	};
	// An operation in progress outranks the branch's divergence.
	let (pip, warm) = match (c.op.is_some(), ahead, behind) {
		(true, ..) => (String::from("!"), true),
		(false, 0, 0) => (String::new(), false),
		(false, a, 0) => (format!("↑{a}"), false),
		(false, 0, b) => (format!("↓{b}"), true),
		(false, a, b) => (format!("↑{a}↓{b}"), true),
	};
	nav.set_foot_mark(ui, icon, &title, &pip, warm);
}

/// `merge` → `Merge`.
fn capitalize(s: &str) -> String {
	let mut chars = s.chars();
	chars
		.next()
		.map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
	use rustc_hash::FxHashSet;

	use super::{Kind, Meta, Row, nest, stash_label};

	fn leaf(name: &&str, label: String, depth: u8) -> Row {
		Row {
			kind: Kind::Tag { name: (*name).to_owned(), target: String::new() },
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
		assert_eq!(out[1].meta, Meta::Text(String::from("2")), "the folder counts its branches");
	}

	#[test]
	fn stash_labels_drop_boilerplate_only_for_named_stashes() {
		assert_eq!(stash_label("On main: fix later"), "fix later");
		assert_eq!(stash_label("WIP on main: 1a2b3c4 subject"), "WIP on main: 1a2b3c4 subject");
	}
}
