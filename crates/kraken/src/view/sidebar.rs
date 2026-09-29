//! The sidebar: every ref kind of the active repository at once, as a
//! dense digest that collapses to an icon rail.
//!
//! Under the filter (`/`, matching across every kind, chips too), each kind
//! is a section (kit `NavGroup`: label, mono count, hover action; a click on
//! its title folds it, persisted per kind; a filter unfolds the sections with
//! hits): branches as a folder tree of 24px rows (the checked-out one bold
//! with a check, ahead/behind in mono), remotes as one row per remote with
//! its branches beneath in a sub-list capped at 5½ rows that scrolls inside
//! behind a fade, tags and stashes as chip clouds (the newest tag tinted),
//! worktrees and submodules as rows. Kinds with nothing to list fold into one
//! dim line. Changes and the terminal are not here: the graph's working-tree
//! row opens Changes (`W`), the topbar holds the terminal (⌃\`).
//!
//! The foot holds an in-progress-operation card and the branch footer
//! (head, ahead/behind, upstream and commit count under a hairline).
//! Collapsed (`[`), the digest springs into a 56px rail (kit
//! [`RailMorph`]): one icon per non-empty kind with a count pip (a click
//! expands and scrolls to that section; keys 1–6 do the same) and the
//! branch button with an ahead/behind pip. Welcome tabs list the recent
//! repositories instead.
//!
//! Rows and chips: click jumps to the ref's commit, double-click checks it
//! out, right-click (or ⌃-click) opens its menu, branches and tags drag onto
//! each other ([`super::refdrag`]); ↑↓ move between them, ⏎ activates. Each
//! section rebuilds only when its content changes.

use std::cmp::Ordering;

use rustc_hash::FxHashSet;
use stencil_icons::Icon;
use stencil_kit::{
	DotState, NavGroup, NavGroupHandle, StatusDot,
	motion::{Frame, MorphRun, RailMorph, centre, ramp},
};
use stencil_ui::{
	Component, Event, EventKind, Key, NodeId, PointerButton, ScrollBlock, css::Property as P,
	gfx::Rect, ui,
};

use super::{Kraken, dialog::Form, fmt, menus, menus::RefTarget, refdrag};
use crate::git::{
	model::{Branch, Head, Oid, OperationKind, SubmoduleState, short},
	ops::Op,
};

/// Remote branches a remote's sub-list shows before it scrolls.
const SUB_ROWS: usize = 5;

/// A kind of ref: one section of the digest and one rail icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
	/// Local branches (a folder tree on `/`).
	Branches,
	/// Remotes with their remote-tracking branches.
	Remotes,
	/// Tags.
	Tags,
	/// Stash entries.
	Stashes,
	/// Linked worktrees.
	Worktrees,
	/// Submodules.
	Submodules,
}

impl Kind {
	/// Every kind in digest order (keys 1–6).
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

	/// The kind for key `key`.
	pub fn from_key(key: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|k| k.key() == key)
	}

	/// Section title.
	const fn label(self) -> &'static str {
		match self {
			Self::Branches => "Branches",
			Self::Remotes => "Remotes",
			Self::Tags => "Tags",
			Self::Stashes => "Stashes",
			Self::Worktrees => "Worktrees",
			Self::Submodules => "Submodules",
		}
	}

	/// Rail icon.
	const fn icon(self) -> Icon {
		match self {
			Self::Branches => Icon::Branch,
			Self::Remotes => Icon::Globe,
			Self::Tags => Icon::Tag,
			Self::Stashes => Icon::Stash,
			Self::Worktrees => Icon::Layers,
			Self::Submodules => Icon::Box,
		}
	}

	/// The header action: icon, label, title.
	const fn action(self) -> Option<(Icon, &'static str, &'static str)> {
		match self {
			Self::Branches => Some((Icon::Plus, "New branch", "New branch  ⌘B")),
			Self::Remotes => Some((Icon::Plus, "Add remote", "Add remote")),
			Self::Tags => Some((Icon::Plus, "New tag", "New tag at HEAD")),
			Self::Stashes => Some((Icon::Plus, "Stash changes", "Stash changes")),
			Self::Worktrees | Self::Submodules => None,
		}
	}

	/// Position in [`Self::ALL`].
	const fn index(self) -> usize {
		self as usize
	}
}

/// The sidebar's nodes and state.
#[derive(Default)]
pub struct Sidebar {
	/// The mounted digest ([`mount`]).
	nodes:     Option<Nodes>,
	/// Collapsed folder keys (`b:feature`, `b:feature/ui`) and remotes
	/// (`r:origin`).
	closed:    FxHashSet<String>,
	/// The filter text.
	query:     String,
	/// Sections folded while filtering (reset with the filter).
	shut:      FxHashSet<Kind>,
	/// What each section last showed.
	shown:     [Option<Section>; 6],
	/// What the recent list last showed (welcome tabs).
	recent:    Option<Vec<(String, String)>>,
	/// What the chrome (counts, foot) last showed.
	chrome:    Option<Chrome>,
	/// The shape on screen: collapsed to the rail.
	collapsed: bool,
	/// The running collapse/expand morph.
	morph:     MorphRun,
}

/// The mounted parts.
struct Nodes {
	/// `.ks`: filter, sections and foot at the sidebar's full width.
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
	/// `.ks-recent`: recent repositories (welcome tabs).
	recent: NodeId,
	/// Its rows.
	rows:   NodeId,
	/// Its count.
	rcount: NodeId,
	/// `.op-host` in the foot.
	op:     NodeId,
	/// `.k-branch`, the branch footer.
	card:   NodeId,
	/// Rail buttons and their pips, per [`Kind`].
	rks:    [(NodeId, NodeId); 6],
	/// `.ks-rfoot`: the branch footer's rail button.
	rfoot:  NodeId,
	/// Its icon.
	ricon:  NodeId,
	/// Its pip.
	rpip:   NodeId,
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
	/// A collapsible folder or remote (`key` in [`Sidebar::closed`]).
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

/// Counts and foot state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Chrome {
	/// Commits loaded (and whether more exist).
	commits: (usize, bool),
	/// The branch footer.
	card:    Option<Card>,
	/// The in-progress operation: kind and conflicts.
	op:      Option<(OperationKind, Vec<String>)>,
	/// Unfiltered counts per [`Kind`] (remotes: their branches).
	counts:  [usize; 6],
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

/// Mounts the digest and its rail into `#sidebar`.
pub fn mount(app: &mut Kraken) {
	let side = app.regions.sidebar;
	let ui = &mut app.ui;
	ui.add_class(side, "ks-host");
	let r = ui!(ui, side =>
		<div ref=body class="ks">
			<label ref=filter class="nv-filter">
				<i:funnel/>
				<input ref=input placeholder="Filter refs" aria-label="Filter refs" autocomplete="off" spellcheck="false"/>
				<button ref=clear class="x" aria-label="Clear filter" title="Clear filter  esc"><i:x/></button>
			</label>
			<nav ref=list class="ks-list" aria-label="Refs">
				<div ref=recent class="ks-recent">
					<div class="nav-head"><span>"Recent"</span><span ref=rcount class="n"/></div>
					<div ref=rows class="ks-rows"/>
				</div>
			</nav>
			<div class="ks-foot">
				<div ref=op class="op-host" style="display:contents"/>
				<div ref=card class="k-branch"/>
			</div>
		</div>
	);
	let groups = Kind::ALL.map(|kind| {
		let mut g = NavGroup::<Kraken>::default()
			.key(kind.key())
			.label(kind.label())
			.on_toggle(move |app: &mut Kraken, folded| fold(app, kind, folded));
		if let Some(action) = kind.action() {
			g = g
				.action(action)
				.on_action(move |app: &mut Kraken| act(app, kind));
		}
		Component::mount(g, &mut app.ui, r.list)
	});
	let ui = &mut app.ui;
	let fold = ui!(ui, r.list => <div class="nav-fold"><span class="lbl"/></div>).root;
	let none = ui!(ui, r.list => <div class="nv-empty"/>).root;
	let rail = ui!(ui, side => <nav class="ks-rail" aria-label="Ref kinds"/>).root;
	let rks = Kind::ALL.map(|kind| {
		let b = ui!(ui, rail =>
			<button ref=button class="ks-rk" data-k={kind.key()}
				on:click={move |app: &mut Kraken, _| jump(app, kind)}>
				{kind.icon()}
				<span ref=pip class="n"/>
			</button>
		);
		(b.button, b.pip)
	});
	let f = ui!(ui, side =>
		<button ref=rfoot class="ks-rfoot" on:click={|app: &mut Kraken, _| set_collapsed(app, false)}>
			<span ref=icon class="ic"><i:branch/></span>
			<span ref=pip class="n"/>
		</button>
	);
	wire_filter(app, r.input, r.clear);
	wire_keys(app, r.list);
	app.sidebar = Sidebar {
		nodes: Some(Nodes {
			body: r.body,
			filter: r.filter,
			input: r.input,
			list: r.list,
			groups,
			fold,
			none,
			recent: r.recent,
			rows: r.rows,
			rcount: r.rcount,
			op: r.op,
			card: r.card,
			rks,
			rfoot: f.rfoot,
			ricon: f.icon,
			rpip: f.pip,
		}),
		..Sidebar::default()
	};
	let collapsed = app.session.settings.sidebar_collapsed;
	apply(app, collapsed);
}

/// The filter's typing, Esc (clear, then blur), ↓ (into the list) and
/// clear button.
fn wire_filter(app: &mut Kraken, input: NodeId, clear: NodeId) {
	let ui = &mut app.ui;
	ui.on(input, EventKind::Input, |app: &mut Kraken, ev: &mut Event| {
		let text = app.ui.input_value(ev.target).to_owned();
		set_query(app, &text);
	});
	ui.on(input, EventKind::KeyDown, |app: &mut Kraken, ev: &mut Event| match ev.key {
		Some(Key::Escape) => {
			if app.sidebar.query.is_empty() {
				app.ui.blur();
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
	ui.on(clear, EventKind::Click, move |app: &mut Kraken, ev: &mut Event| {
		clear_filter(app);
		app.ui.focus(input);
		ev.prevent();
	});
}

/// ↑↓ Home End between the list's rows, chips and section titles (↑ from
/// the first returns to the filter); the global graph keys never see them.
fn wire_keys(app: &mut Kraken, list: NodeId) {
	app.ui
		.on(list, EventKind::KeyDown, |app: &mut Kraken, ev: &mut Event| {
			let Some(key) = ev.key.clone() else {
				return;
			};
			if ev.mods.meta || ev.mods.ctrl || ev.mods.alt {
				return;
			}
			let all = focusables(app);
			let at = all.iter().position(|&n| n == ev.target);
			let to = match (key, at) {
				(Key::Down, Some(i)) => all.get(i + 1).copied(),
				(Key::Up, Some(0)) => {
					let input = app.sidebar.nodes.as_ref().map(|n| n.input);
					if let Some(input) = input {
						app.ui.focus(input);
					}
					None
				},
				(Key::Up, Some(i)) => all.get(i - 1).copied(),
				(Key::Home, _) => all.first().copied(),
				(Key::End, _) => all.last().copied(),
				(Key::Down | Key::Up, None) => all.first().copied(),
				_ => return,
			};
			if let Some(node) = to {
				focus(app, node);
			}
			ev.prevent();
			ev.stop();
		});
}

/// The list's buttons in document order, skipping hidden sections and the
/// insides of folded ones.
fn focusables(app: &Kraken) -> Vec<NodeId> {
	let mut out = Vec::new();
	let Some(n) = &app.sidebar.nodes else {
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

/// Focuses `node`, scrolling it into view.
fn focus(app: &mut Kraken, node: NodeId) {
	app.ui.focus(node);
	app.ui.scroll_into_view(node, ScrollBlock::Nearest);
}

/// Sets the filter text (a new filter forgets folds made during the last).
fn set_query(app: &mut Kraken, text: &str) {
	if text.trim().is_empty() || app.sidebar.query.trim().is_empty() {
		app.sidebar.shut.clear();
	}
	text.clone_into(&mut app.sidebar.query);
	if let Some(n) = &app.sidebar.nodes {
		let filter = n.filter;
		app.ui.toggle_class(filter, "has", !text.is_empty());
	}
	sync(app);
}

/// Types `text` into the filter.
pub fn filter(app: &mut Kraken, text: &str) {
	if let Some(n) = &app.sidebar.nodes {
		let input = n.input;
		app.ui.set_input_value(input, text);
	}
	set_query(app, text);
}

/// Empties the filter.
fn clear_filter(app: &mut Kraken) {
	filter(app, "");
}

/// A click on section `kind`'s title folded (or unfolded) it: persisted,
/// or only for this filter while one is typed.
fn fold(app: &mut Kraken, kind: Kind, folded: bool) {
	if app.sidebar.query.trim().is_empty() {
		set_folded(app, kind, folded);
		app.session.save_settings();
	} else if folded {
		app.sidebar.shut.insert(kind);
	} else {
		app.sidebar.shut.remove(&kind);
	}
	sync(app);
}

/// Folds or unfolds section `kind` in the settings (not saved).
pub fn set_folded(app: &mut Kraken, kind: Kind, folded: bool) {
	let list = &mut app.session.settings.sidebar_folded;
	list.retain(|k| k != kind.key());
	if folded {
		list.push(kind.key().to_owned());
	}
}

/// Collapses the sidebar to the rail or expands it (persisted).
pub fn set_collapsed(app: &mut Kraken, collapsed: bool) {
	app.session.settings.sidebar_collapsed = collapsed;
	app.session.save_settings();
	app.render();
}

/// Rail icons and keys 1–6: expands the sidebar, unfolds section `kind`
/// and scrolls it into view with its title focused.
pub fn jump(app: &mut Kraken, kind: Kind) {
	let s = &mut app.session.settings;
	s.sidebar_collapsed = false;
	s.sidebar_folded.retain(|k| k != kind.key());
	app.sidebar.shut.remove(&kind);
	app.session.save_settings();
	app.render();
	let Some(n) = &app.sidebar.nodes else {
		return;
	};
	let (group, head) = (n.groups[kind.index()].root, n.groups[kind.index()].head);
	if app.ui.has_class(group, "gone") {
		return;
	}
	app.ui.scroll_into_view(group, ScrollBlock::Start);
	app.ui.focus(head);
}

/// `/`: focuses the filter, expanding the rail first.
pub fn focus_filter(app: &mut Kraken) {
	if app.session.settings.sidebar_collapsed {
		set_collapsed(app, false);
	}
	if let Some(n) = &app.sidebar.nodes {
		let input = n.input;
		app.ui.focus(input);
	}
}

/// The sidebar's shape for `state`: collapsed, the filter, folded kinds and
/// each section (count, on screen, folded).
pub fn state(app: &Kraken) -> serde_json::Value {
	let sections: Vec<serde_json::Value> = Kind::ALL
		.iter()
		.zip(&app.sidebar.shown)
		.map(|(kind, shown)| {
			serde_json::json!({
				"kind": kind.key(),
				"count": shown.as_ref().map_or(0, |s| s.count),
				"shown": shown.as_ref().is_some_and(|s| !s.content.is_empty()),
				"folded": folded(app, *kind),
			})
		})
		.collect();
	serde_json::json!({
		"collapsed": app.sidebar.collapsed,
		"filter": app.sidebar.query,
		"folded": app.session.settings.sidebar_folded,
		"sections": sections,
	})
}

/// Whether section `kind` shows folded: persisted, or while filtering only
/// when folded during this filter.
fn folded(app: &Kraken, kind: Kind) -> bool {
	if app.sidebar.query.trim().is_empty() {
		app.session
			.settings
			.sidebar_folded
			.iter()
			.any(|k| k == kind.key())
	} else {
		app.sidebar.shut.contains(&kind)
	}
}

/// Section `kind`'s header action.
fn act(app: &mut Kraken, kind: Kind) {
	match kind {
		Kind::Branches => super::topbar::new_branch(app),
		Kind::Remotes => super::dialog::open(app, Form::AddRemote),
		Kind::Tags => {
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
		Kind::Stashes => super::dialog::open(app, Form::Stash),
		Kind::Worktrees | Kind::Submodules => {},
	}
}

// ------------------------------------------------------------------ models

/// Section `kind` for the active repository and filter (empty content: the
/// section hides).
fn section(app: &Kraken, kind: Kind) -> Section {
	let empty = Section { count: 0, content: Content::Rows(Vec::new()) };
	let Some(repo) = app.session.repo() else {
		return empty;
	};
	let snap = &repo.snap;
	let q = app.sidebar.query.trim().to_lowercase();
	let keep = |name: &str| q.is_empty() || name.to_lowercase().contains(&q);
	let closed = &app.sidebar.closed;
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
				closed,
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
				let is_closed = closed.contains(&format!("r:{}", remote.name)) && q.is_empty();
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
					title: format!("stash@{{{}}} · {}", s.index, fmt::ago(s.time, now)),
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
					item:  Item::Worktree { path: w.path.clone() },
					dim:   String::new(),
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
					item: Item::Folder { key, closed: is_closed },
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

/// Counts and foot state.
fn chrome(app: &Kraken) -> Chrome {
	let Some(repo) = app.session.repo() else {
		return Chrome {
			commits: (0, false),
			card:    None,
			op:      None,
			counts:  [0; 6],
			present: [false; 6],
		};
	};
	let snap = &repo.snap;
	let current = snap.branches.iter().find(|b| b.current);
	let (head, detached) = match &snap.head {
		Head::Branch { name, .. } => (name.clone(), false),
		Head::Detached { oid } => (short(oid).to_owned(), true),
	};
	let counts = [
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
	];
	let mut present = counts.map(|n| n > 0);
	present[Kind::Remotes.index()] = !snap.remotes.is_empty();
	Chrome {
		commits: (snap.commits.len(), snap.has_more),
		card: Some(Card {
			head,
			detached,
			upstream: current.and_then(|b| b.upstream.clone()),
			ab: current.map_or((0, 0), |b| (b.ahead, b.behind)),
			running: repo.running.iter().map(|p| p.label.clone()).collect(),
			fetched: repo.last_fetch,
			loading: !repo.ready,
		}),
		op: snap
			.operation
			.as_ref()
			.map(|o| (o.kind, o.conflicts.clone())),
		counts,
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
		[one] => format!("No {one}"),
		[init @ .., last] => format!("No {} or {last}", init.join(", ")),
	}
}

// -------------------------------------------------------------------- sync

/// Brings the sidebar to the session: shape (morphing), sections, recent
/// list and chrome, each only when it changed.
pub fn sync(app: &mut Kraken) {
	if app.sidebar.nodes.is_none() {
		return;
	}
	let collapsed = app.session.settings.sidebar_collapsed;
	if collapsed != app.sidebar.collapsed {
		if app.ui.reduced_motion {
			apply(app, collapsed);
		} else {
			morph(app, collapsed);
		}
	}
	let repo = app.session.repo().is_some();
	sync_recent(app, repo);
	let chrome = chrome(app);
	let filtering = !app.sidebar.query.trim().is_empty();
	let mut hits = 0;
	for kind in Kind::ALL {
		let next = section(app, kind);
		hits += next.count;
		let i = kind.index();
		let Some(n) = &app.sidebar.nodes else {
			return;
		};
		let group = n.groups[i];
		if app.sidebar.shown[i].as_ref() != Some(&next) {
			mount_section(app, group, &next);
			app.sidebar.shown[i] = Some(next);
		}
		let fold = folded(app, kind);
		group.set_collapsed(&mut app.ui, fold);
	}
	let Some(n) = &app.sidebar.nodes else {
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
		let text = format!("No refs match “{}”", app.sidebar.query.trim());
		app.ui.set_text(none, &text);
	}
	app.ui.toggle_class(none, "gone", !miss);
	app.ui.toggle_class(filter, "gone", !repo);
	if app.sidebar.chrome.as_ref() != Some(&chrome) {
		sync_chrome(app, &chrome);
		app.sidebar.chrome = Some(chrome);
	}
}

/// Shows the recent repositories on welcome tabs (hides them otherwise).
fn sync_recent(app: &mut Kraken, repo: bool) {
	let Some(n) = &app.sidebar.nodes else {
		return;
	};
	let (recent, rows, rcount) = (n.recent, n.rows, n.rcount);
	app.ui.toggle_class(recent, "gone", repo);
	let next = if repo {
		Vec::new()
	} else {
		app.session
			.settings
			.recent
			.iter()
			.take(12)
			.map(|r| (r.name.clone(), r.path.display().to_string()))
			.collect()
	};
	if app.sidebar.recent.as_ref() == Some(&next) {
		return;
	}
	let ui = &mut app.ui;
	ui.clear_children(rows);
	ui.set_text(rcount, &next.len().to_string());
	if next.is_empty() && !repo {
		ui!(ui, rows => <div class="nv-empty">"No recent repositories"</div>);
	}
	for (name, path) in &next {
		let p = std::path::PathBuf::from(path);
		let (dir, _) = fmt::split_path(path);
		ui!(ui, rows =>
			<button class="nav-row" title={path.clone()} on:click={move |app: &mut Kraken, _| super::welcome::open_path(app, &p)}>
				<i:folder/><span class="lbl">{name.clone()}</span><span class="meta">{short_dir(dir)}</span>
			</button>
		);
	}
	app.sidebar.recent = Some(next);
}

/// The last directory segment of `dir` (`…/work/`), for recent rows.
fn short_dir(dir: &str) -> String {
	let trimmed = dir.trim_end_matches('/');
	trimmed
		.rsplit('/')
		.next()
		.map_or_else(String::new, |d| format!("{d}/"))
}

/// Replaces a section's content and count (hidden when empty).
fn mount_section(app: &mut Kraken, group: NavGroupHandle, s: &Section) {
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
fn mount_remote(app: &mut Kraken, items: NodeId, remote: &Remote) {
	let key = format!("r:{}", remote.name);
	let ui = &mut app.ui;
	let r = ui!(ui, items =>
		<button ref=el class="nav-row folder ks-remote" class:closed={remote.closed}
			aria-expanded={if remote.closed { "false" } else { "true" }}
			title={format!("{} · {}", remote.name, fmt::count(remote.count, "branch", "branches"))}>
			<i:chev class="fchev"/>
			<i:globe/>
			<span class="lbl">{remote.name.clone()}</span>
			<span class="meta">{remote.count.to_string()}</span>
		</button>
	);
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
		app.ui
			.on(sub, EventKind::Scroll, move |app: &mut Kraken, _| {
				let end = app.ui.node(sub).scroll[1] >= app.ui.max_scroll(sub)[1] - 1.0;
				app.ui.toggle_class(sub, "end", end);
			});
	}
}

/// Mounts one row into `items`.
fn mount_row(app: &mut Kraken, items: NodeId, row: &Row) {
	let ui = &mut app.ui;
	let folder = matches!(row.item, Item::Folder { .. });
	let closed = matches!(row.item, Item::Folder { closed: true, .. });
	let icon = match &row.item {
		Item::Folder { .. } => Icon::Folder,
		Item::Branch { .. } if row.cur => Icon::Check,
		Item::Branch { .. } | Item::Remote { .. } => Icon::Branch,
		Item::Tag { .. } => Icon::Tag,
		Item::Stash { .. } => Icon::Stash,
		Item::Worktree { .. } => Icon::Layers,
		Item::Submodule { .. } => Icon::Box,
	};
	let full = format!("{}{}", row.dim, row.label);
	let r = ui!(ui, items =>
		<button ref=el class="nav-row" class:cur={row.cur} class:folder={folder} class:closed={closed} title={full}>
			if folder { <i:chev class="fchev"/> }
			{icon}
			<span ref=lbl class="lbl"/>
			<span ref=meta class="meta"/>
		</button>
	);
	if folder {
		ui.set_attr(r.el, "aria-expanded", if closed { "false" } else { "true" });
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
	wire(app, r.el, row.item.clone());
}

/// Mounts one chip into `cloud`.
fn mount_chip(app: &mut Kraken, cloud: NodeId, chip: &Chip) {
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
fn wire(app: &mut Kraken, el: NodeId, item: Item) {
	match &item {
		Item::Branch { name, .. } => {
			refdrag::attach(app, el, &RefTarget { name: name.clone(), tag: false });
		},
		Item::Remote { remote, name, .. } => {
			refdrag::attach(app, el, &RefTarget { name: format!("{remote}/{name}"), tag: false });
		},
		Item::Tag { name, .. } => {
			refdrag::attach(app, el, &RefTarget { name: name.clone(), tag: true });
		},
		_ => {},
	}
	let k = item.clone();
	app.ui.on(el, EventKind::Click, move |app: &mut Kraken, _| {
		if refdrag::swallow_click(app) {
			return;
		}
		click(app, &k);
	});
	let k = item.clone();
	app.ui
		.on(el, EventKind::DblClick, move |app: &mut Kraken, _| double(app, &k));
	app.ui
		.on(el, EventKind::PointerDown, move |app: &mut Kraken, ev: &mut Event| {
			if ev.button == PointerButton::Secondary
				|| (ev.button == PointerButton::Primary && ev.mods.ctrl)
			{
				context(app, &item, ev.x, ev.y);
				ev.prevent();
				ev.stop();
			}
		});
}

/// A plain click: folders and remotes toggle, refs jump to their commit,
/// stashes open in the inspector, worktrees and submodules open as tabs.
fn click(app: &mut Kraken, item: &Item) {
	match item {
		Item::Folder { key, .. } => {
			if !app.sidebar.closed.remove(key) {
				app.sidebar.closed.insert(key.clone());
			}
			sync(app);
		},
		Item::Branch { target, .. } | Item::Remote { target, .. } | Item::Tag { target, .. } => {
			let target = target.clone();
			super::prefs::close(app);
			app.session.with_repo(|repo, _| {
				repo.close_file();
				repo.jump(&target);
			});
			app.render();
		},
		Item::Stash { target, .. } => {
			let target = target.clone();
			app.session.with_repo(|repo, _| repo.inspect(&target));
			app.render();
		},
		Item::Worktree { path } => super::welcome::open_path(app, &path.clone()),
		Item::Submodule { path } => {
			let abs = app.session.repo().map(|r| r.root.join(path));
			if let Some(abs) = abs {
				super::welcome::open_path(app, &abs);
			}
		},
	}
}

/// A double click checks the ref out (applies a stash).
fn double(app: &mut Kraken, item: &Item) {
	let op = match item {
		Item::Branch { name, .. } => Op::Checkout(name.clone()),
		Item::Remote { remote, name, .. } => Op::Checkout(format!("{remote}/{name}")),
		Item::Tag { name, .. } => Op::CheckoutDetached(name.clone()),
		Item::Stash { index, .. } => Op::StashApply(*index),
		_ => return,
	};
	app.session.run(op);
	app.render();
}

/// Right-click: the ref's menu.
fn context(app: &mut Kraken, item: &Item, x: f32, y: f32) {
	match item {
		Item::Branch { name, .. } => menus::branch(app, name, None, x, y),
		Item::Remote { remote, name, .. } => menus::branch(app, name, Some(remote), x, y),
		Item::Tag { name, .. } => menus::tag(app, name, x, y),
		Item::Stash { index, .. } => menus::stash(app, *index, x, y),
		Item::Folder { key, .. } if key.starts_with("r:") => {
			let remote = key[2..].to_owned();
			let items = vec![
				stencil_kit::MenuItem::new(format!("Fetch {remote}"))
					.lead(Icon::Fetch)
					.on_click(|app: &mut Kraken| {
						app.session.fetch();
						app.render();
					}),
				stencil_kit::MenuItem::new("Open on the web")
					.lead(Icon::Globe)
					.on_click({
						let remote = remote.clone();
						move |app: &mut Kraken| super::web::open_remote(app, &remote)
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

/// Syncs the rail's kind icons, the operation card, the branch footer and
/// its rail button.
fn sync_chrome(app: &mut Kraken, c: &Chrome) {
	let Some(n) = &app.sidebar.nodes else {
		return;
	};
	let (op, card, rks, rfoot, ricon, rpip) = (n.op, n.card, n.rks, n.rfoot, n.ricon, n.rpip);
	let ui = &mut app.ui;
	for (kind, &(button, pip)) in Kind::ALL.iter().zip(&rks) {
		let count = c.counts[kind.index()];
		ui.toggle_class(button, "gone", !c.present[kind.index()]);
		let what = format!("{} · {count}", kind.label());
		ui.set_attr(button, "title", format!("{what}  {}", kind.index() + 1));
		ui.set_attr(button, "aria-label", what);
		let text = if count > 99 {
			String::from("99+")
		} else {
			count.to_string()
		};
		if ui.text_content(pip) != text {
			ui.set_text(pip, &text);
		}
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
	ui.clear_children(ricon);
	let Some(k) = &c.card else {
		Component::mount(Icon::Branch, ui, ricon);
		ui.set_attr(rfoot, "title", "No repository");
		ui.set_attr(rfoot, "aria-label", "No repository");
		ui.set_text(rpip, "");
		ui.remove_class(rpip, "has");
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
	Component::mount(icon, ui, ricon);
	ui.set_attr(rfoot, "title", format!("{title}  ["));
	ui.set_attr(rfoot, "aria-label", title);
	ui.set_text(rpip, &pip);
	ui.toggle_class(rpip, "has", !pip.is_empty());
	ui.toggle_class(rpip, "warm", warm);
}

/// `merge` → `Merge`.
fn capitalize(s: &str) -> String {
	let mut chars = s.chars();
	chars
		.next()
		.map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

// ------------------------------------------------------------------ shape

/// Switches the shape's classes at once (no motion), cancelling a morph.
fn apply(app: &mut Kraken, collapsed: bool) {
	app.sidebar.collapsed = collapsed;
	let mut run = std::mem::take(&mut app.sidebar.morph);
	run.cancel(&mut app.ui);
	let side = app.regions.sidebar;
	let html = app.ui.root();
	app.ui.remove_class(side, "morph");
	app.ui.toggle_class(side, "rail", collapsed);
	app.ui.toggle_class(html, "ks-railed", collapsed);
}

/// Where the morph's shared parts are in one shape.
struct Snap {
	/// `#sidebar` width.
	host:  f32,
	/// `#panel` left edge.
	panel: f32,
	/// Each rail icon's place in the digest: its section title's leading
	/// edge (kept inside the list's visible span).
	side:  [(f64, f64); 6],
	/// Each rail button.
	rail:  [Rect; 6],
	/// The branch footer's leading icon.
	lead:  Option<Rect>,
	/// The footer's rail button.
	rfoot: Rect,
}

/// Measures the shared parts.
fn snap(app: &mut Kraken) -> Option<Snap> {
	let n = app.sidebar.nodes.as_ref()?;
	let (list, groups, rks, card, rfoot) = (n.list, n.groups, n.rks, n.card, n.rfoot);
	let (side, panel) = (app.regions.sidebar, app.regions.panel);
	let ui = &mut app.ui;
	let lr = ui.rect(list);
	let (top, bottom) = (f64::from(lr.y) + 14.0, f64::from(lr.y + lr.h) - 14.0);
	let side_at = groups.map(|g| {
		let h = ui.rect(g.head);
		let y = if h.h > 0.0 {
			f64::from(h.y + h.h / 2.0)
		} else {
			top
		};
		(f64::from(h.x.max(lr.x)) + 17.5, y.clamp(top, bottom.max(top)))
	});
	let lead = first_icon(ui, card);
	Some(Snap {
		host:  ui.rect(side).w,
		panel: ui.rect(panel).x,
		side:  side_at,
		rail:  rks.map(|(b, _)| ui.rect(b)),
		lead:  lead.map(|l| ui.rect(l)),
		rfoot: ui.rect(rfoot),
	})
}

/// The first `.ico` under `node` (depth first).
fn first_icon(ui: &stencil_ui::Ui<Kraken>, node: NodeId) -> Option<NodeId> {
	for &child in ui.children(node) {
		if ui.has_class(child, "ico") {
			return Some(child);
		}
		if let Some(found) = first_icon(ui, child) {
			return Some(found);
		}
	}
	None
}

/// The collapse/expand morph: measure, switch, measure, then spring the
/// sidebar's width and the panel's edge in lockstep while the digest fades
/// and slides at its full width, each kind's rail icon travels between its
/// section title and its rail place, pips pop and the footer's icon hands
/// over to its rail button.
fn morph(app: &mut Kraken, collapsed: bool) {
	let Some(a) = snap(app) else {
		return;
	};
	apply(app, collapsed);
	let side = app.regions.sidebar;
	app.ui.add_class(side, "morph");
	let Some(b) = snap(app) else {
		return;
	};
	let Some(n) = &app.sidebar.nodes else {
		return;
	};
	let (body, rks, rfoot, rpip) = (n.body, n.rks, n.rfoot, n.rpip);
	let panel = app.regions.panel;
	// The digest's layout is the one where it shows.
	let digest = if collapsed { &a } else { &b };
	let ui = &mut app.ui;
	let mut m = RailMorph::new(collapsed);
	let p = m.path;
	m.width(ui, side, a.host, b.host);
	m.left(ui, panel, a.panel, b.panel);
	m.body(ui, body, (0.0, 0.0));
	for (i, &(button, pip)) in rks.iter().enumerate() {
		if ui.has_class(button, "gone") {
			continue;
		}
		// The rail is the same in both shapes: the icon rests there.
		let (from, rest) = (digest.side[i], centre(b.rail[i]));
		m.run(ui, button, |x| {
			Frame::new()
				.set(P::Opacity, format!("{:.3}", ramp(p.r(x), 0.0, 0.35)))
				.set(P::Transform, p.travel(from, rest, rest, x))
		});
		m.pip(ui, pip);
	}
	let from = digest.lead.map_or((0.0, 0.0), |l| {
		let (cl, cr) = (centre(l), centre(b.rfoot));
		(cl.0 - cr.0, cl.1 - cr.1)
	});
	m.handover(ui, rfoot, from);
	m.pip(ui, rpip);
	app.sidebar.morph = m.start(&mut app.ui, move |app: &mut Kraken| {
		app.ui.remove_class(side, "morph");
	});
}

#[cfg(test)]
mod tests {
	use std::cmp::Ordering;

	use rustc_hash::FxHashSet;

	use super::{Item, Meta, Row, fold_line, nest, stash_label, version_cmp};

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
