//! The topbar: repository switcher, breadcrumbs and the toolbar.
//!
//! Sidebar toggle and mark, the repository switcher (tabs, recents, open /
//! clone / create), breadcrumbs (branch with ahead/behind, then what the
//! inspector or diff shows), the sync group (fetch, pull with its mode menu,
//! push), undo/redo, quick actions (branch, stash, pop, terminal, more), the
//! ⌘K trigger, the bell and preferences.

use stencil_icons::Icon;
use stencil_kit::{MenuItem, SearchTrigger};
use stencil_ui::{Event, NodeId, ui};

use super::{Kraken, dialog::Form, fmt, menus, palette};
use crate::{
	git::{
		model::{Head, LfsOp, PullMode, Scope, short},
		ops::Op,
	},
	session::repo::Selection,
};

/// Mounted topbar refs.
#[derive(Clone, Debug, Default)]
pub struct Topbar {
	/// Repository initials.
	repo_av: NodeId,
	/// Repository name.
	repo_nm: NodeId,
	/// Open tab count badge.
	tabs_n:  NodeId,
	/// `#crumbs`.
	crumbs:  NodeId,
	/// The sync group.
	sync:    NodeId,
	/// Fetch.
	fetch:   NodeId,
	/// Pull (with the behind count).
	pull:    NodeId,
	/// Push (with the ahead count).
	push:    NodeId,
	/// Undo.
	undo:    NodeId,
	/// Redo.
	redo:    NodeId,
	/// The action group (branch, stash, pop, terminal, more).
	actions: NodeId,
	/// Terminal toggle.
	term:    NodeId,
	/// Bell.
	bell:    NodeId,
	/// What the crumbs last showed.
	shown:   Option<Crumbs>,
}

/// What the crumbs and counts show.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Crumbs {
	/// HEAD's label and whether detached.
	head:   Option<(String, bool)>,
	/// Ahead / behind the upstream.
	ab:     (u32, u32),
	/// The trailing crumb: selection or open file.
	tail:   Option<(Icon, String)>,
	/// Operations in flight (labels).
	busy:   Vec<String>,
	/// Undo / redo available.
	undo:   (bool, bool),
	/// Terminal open.
	term:   bool,
	/// Unread notes (and whether any is an error).
	unread: (usize, bool),
	/// Tab count and repository name.
	repo:   (usize, String),
}

/// Mounts the topbar controls.
pub fn mount(app: &mut Kraken) {
	let top = app.regions.topbar;
	let ui = &mut app.ui;
	let r = ui!(ui, top =>
		<div class="tb-root" style="display:contents">
			<button class="icon-btn side-t" aria-label="Toggle sidebar" title="Toggle sidebar  ["
				on:click={|app: &mut Kraken, _| toggle_sidebar(app)}><i:sidebar/></button>
			<span class="logo" title="Kraken"><i:kraken/></span>
			<span class="slash">"/"</span>
			<button class="tb-btn repo-btn" title="Repositories and tabs  ⌘⇧A" on:click={repo_menu}>
				<span ref=repo_av class="ws-av"/>
				<span ref=repo_nm class="nm"/>
				<span ref=tabs_n class="tabs-n"/>
				<i:chev/>
			</button>
			<nav ref=crumbs id="crumbs"/>
			<span class="spacer"/>
			<div ref=sync class="tb-group" role="group" aria-label="Sync">
				<button ref=fetch class="icon-btn sy" title="Fetch all remotes"
					on:click={|app: &mut Kraken, _| { app.session.fetch(); app.render(); }}><i:fetch/></button>
				<button ref=pull class="icon-btn sy" title="Pull"
					on:click={|app: &mut Kraken, _| { app.session.pull(None); app.render(); }}><i:pull/></button>
				<button class="icon-btn sy chev" aria-label="Pull options" title="Pull options" on:click={pull_menu}><i:chev/></button>
				<button ref=push class="icon-btn sy" title="Push"
					on:click={|app: &mut Kraken, _| { app.session.run(Op::Push { force: false }); app.render(); }}><i:push/></button>
			</div>
			<div class="tb-group" role="group" aria-label="History">
				<button ref=undo class="icon-btn" title="Undo  ⌘Z"
					on:click={|app: &mut Kraken, _| undo(app)}><i:undo/></button>
				<button ref=redo class="icon-btn" title="Redo  ⇧⌘Z"
					on:click={|app: &mut Kraken, _| redo(app)}><i:redo/></button>
			</div>
			<div ref=actions class="tb-group" role="group" aria-label="Actions">
				<button class="icon-btn" title="New branch  ⌘B"
					on:click={|app: &mut Kraken, _| new_branch(app)}><i:branch/></button>
				<button class="icon-btn" title="Stash changes"
					on:click={|app: &mut Kraken, _| { app.session.run(Op::Stash(None)); app.render(); }}><i:stash/></button>
				<button class="icon-btn" title="Pop stash"
					on:click={|app: &mut Kraken, _| { app.session.run(Op::StashPop(0)); app.render(); }}><i:rewind/></button>
				<button ref=term class="icon-btn" title="Terminal  ⌃`"
					on:click={|app: &mut Kraken, _| { app.session.toggle_terminal(); app.render(); }}><i:terminal/></button>
				<button class="icon-btn" title="More actions" on:click={more_menu}><i:more/></button>
			</div>
			<SearchTrigger label="Search or run…" keys={&["⌘", "K"]}
				on:click={|app: &mut Kraken, _| palette::open(app, palette::Scope::All)}/>
			<button ref=bell class="icon-btn" style="position:relative" title="Notifications" on:click={|app: &mut Kraken, ev| super::notes::toggle(app, ev)}><i:bell/></button>
			<button class="icon-btn" title="Preferences  ⌘," on:click={|app: &mut Kraken, _| super::prefs::open(app, None)}><i:sliders/></button>
		</div>
	);
	app.topbar = Topbar {
		repo_av: r.repo_av,
		repo_nm: r.repo_nm,
		tabs_n:  r.tabs_n,
		crumbs:  r.crumbs,
		sync:    r.sync,
		fetch:   r.fetch,
		pull:    r.pull,
		push:    r.push,
		undo:    r.undo,
		redo:    r.redo,
		actions: r.actions,
		term:    r.term,
		bell:    r.bell,
		shown:   None,
	};
}

/// What the crumbs and counts show for the session.
fn crumbs(app: &Kraken) -> Crumbs {
	let s = &app.session;
	let repo = s.repo();
	let head = repo.map(|r| match &r.snap.head {
		Head::Branch { name, .. } => (name.clone(), false),
		Head::Detached { oid } => (short(oid).to_owned(), true),
	});
	let ab = repo
		.and_then(|r| r.snap.branches.iter().find(|b| b.current))
		.map_or((0, 0), |b| (b.ahead, b.behind));
	let tail = repo.and_then(|r| {
		if let Some(open) = &r.open {
			let (_, name) = fmt::split_path(&open.request.path);
			return Some((Icon::File, name.to_owned()));
		}
		match &r.sel {
			Selection::None => None,
			Selection::Wip => Some((Icon::Diff, String::from("Working tree"))),
			Selection::Commits { ids, .. } if ids.len() == 1 => {
				Some((Icon::Commit, short(&ids[0]).to_owned()))
			},
			Selection::Commits { ids, .. } => Some((Icon::Commit, format!("{} commits", ids.len()))),
		}
	});
	let busy = repo.map_or_else(Vec::new, |r| r.running.iter().map(|p| p.label.clone()).collect());
	let undo = repo.map_or((false, false), |r| (!r.undo.is_empty(), !r.redo.is_empty()));
	let errors = s
		.notes
		.list
		.iter()
		.rev()
		.take(s.notes.unread)
		.any(|n| n.level == crate::session::notes::Level::Error);
	let name = s.tab().title();
	Crumbs {
		head,
		ab,
		tail,
		busy,
		undo,
		term: s.tab().term_open,
		unread: (s.notes.unread, errors),
		repo: (s.tabs.len(), name),
	}
}

/// Syncs names, crumbs, counts and states.
pub fn sync(app: &mut Kraken) {
	let next = crumbs(app);
	if app.topbar.shown.as_ref() == Some(&next) {
		return;
	}
	let t = app.topbar.clone();
	let ui = &mut app.ui;
	ui.set_text(t.repo_nm, &next.repo.1);
	ui.set_text(t.repo_av, &fmt::initials(&next.repo.1));
	ui.set_style_prop(t.repo_av, "background", &fmt::avatar_background(&next.repo.1));
	ui.set_text(t.tabs_n, &next.repo.0.to_string());
	ui.toggle_class(t.tabs_n, "hidden", next.repo.0 < 2);
	ui.set_style_prop(t.tabs_n, "display", if next.repo.0 < 2 { "none" } else { "inline" });
	ui.clear_children(t.crumbs);
	if let Some((head, detached)) = &next.head {
		ui!(ui, t.crumbs => <span class="sep">"/"</span>);
		let seg = ui!(ui, t.crumbs =>
			<button class="seg branch" class:detached={*detached} title="Switch branch"
				on:click={|app: &mut Kraken, _| palette::open(app, palette::Scope::Branches)}>
				<i:branch/><span>{head.clone()}</span>
			</button>
		)
		.root;
		if next.ab != (0, 0) {
			let ab = ui!(ui, seg => <span class="ab"/>).root;
			if next.ab.0 > 0 {
				ui!(ui, ab => <span>"↑"<b>{next.ab.0.to_string()}</b></span>);
			}
			if next.ab.1 > 0 {
				ui!(ui, ab => <span>"↓"<b>{next.ab.1.to_string()}</b></span>);
			}
		}
	}
	if let Some((icon, text)) = &next.tail {
		ui!(ui, t.crumbs => <span class="sep">"/"</span>);
		ui!(ui, t.crumbs => <span class="seg cur arrive">{*icon}<span>{text.clone()}</span></span>);
	}
	let busy = |label: &str| next.busy.iter().any(|b| b.starts_with(label));
	ui.toggle_class(t.fetch, "busy", busy("Fetch"));
	ui.toggle_class(t.pull, "busy", busy("Pull"));
	ui.toggle_class(t.push, "busy", busy("Push") || busy("Commit and push"));
	set_count(ui, t.pull, next.ab.1);
	set_count(ui, t.push, next.ab.0);
	let has_repo = next.head.is_some();
	for node in [t.fetch, t.pull, t.push] {
		ui.set_attr(node, "disabled", !has_repo);
	}
	ui.set_attr(t.undo, "disabled", !next.undo.0);
	ui.set_attr(t.redo, "disabled", !next.undo.1);
	ui.toggle_class(t.term, "on", next.term);
	ui.toggle_class(t.actions, "no-repo", !has_repo);
	let bell = t.bell;
	for child in ui.children(bell).to_vec() {
		if ui.has_class(child, "dot") {
			ui.remove(child);
		}
	}
	if next.unread.0 > 0 {
		ui!(ui, bell => <i class="dot" class:err={next.unread.1}/>);
	}
	let _ = t.sync;
	app.topbar.shown = Some(next);
}

/// Shows `n` after a sync button's icon (nothing for 0).
fn set_count(ui: &mut stencil_ui::Ui<Kraken>, button: NodeId, n: u32) {
	for child in ui.children(button).to_vec() {
		if ui.has_class(child, "n") {
			ui.remove(child);
		}
	}
	if n > 0 {
		ui!(ui, button => <span class="n">{n.to_string()}</span>);
	}
}

/// `[`: collapses the sidebar to the rail or expands it.
pub fn toggle_sidebar(app: &mut Kraken) {
	let s = &mut app.session.settings;
	s.sidebar_collapsed = !s.sidebar_collapsed;
	app.session.save_settings();
	app.render();
}

/// Undoes the newest recorded operation.
pub fn undo(app: &mut Kraken) {
	let s = &mut app.session;
	s.with_repo(|repo, notes| repo.undo(notes));
	app.render();
}

/// Redoes the newest undone operation.
pub fn redo(app: &mut Kraken) {
	let s = &mut app.session;
	s.with_repo(|repo, notes| repo.redo(notes));
	app.render();
}

/// Opens the new-branch form at `HEAD` (or the selected commit).
pub fn new_branch(app: &mut Kraken) {
	let Some(repo) = app.session.repo() else {
		return;
	};
	let at = repo.sel.commit().map(str::to_owned);
	super::dialog::open(app, Form::CreateBranch { at });
}

/// The repository menu: open tabs, recents, and open / clone / create.
fn repo_menu(app: &mut Kraken, ev: &mut Event) {
	let mut items = Vec::new();
	for (i, tab) in app.session.tabs.iter().enumerate() {
		let icon = if i == app.session.active {
			Icon::Check
		} else {
			Icon::Folder
		};
		items.push(
			MenuItem::new(tab.title())
				.lead(icon)
				.on_click(move |app: &mut Kraken| {
					app.session.select_tab(i);
					app.render();
				}),
		);
	}
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new("New tab")
			.lead(Icon::Plus)
			.sub("⌘T")
			.on_click(|app: &mut Kraken| {
				app.session.new_tab();
				app.render();
			}),
	);
	items.push(
		MenuItem::new("Switch tab…")
			.lead(Icon::Search)
			.sub("⌘⇧A")
			.on_click(|app: &mut Kraken| {
				palette::open(app, palette::Scope::Tabs);
			}),
	);
	let active = app.session.active;
	items.push(MenuItem::new("Close tab").lead(Icon::X).sub("⌘W").on_click(
		move |app: &mut Kraken| {
			app.session.close_tab(active);
			app.render();
		},
	));
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new("Open repository…")
			.lead(Icon::Folder)
			.sub("⌘O")
			.on_click(|app: &mut Kraken| {
				super::dialog::open(app, Form::OpenRepo);
			}),
	);
	items.push(
		MenuItem::new("Clone…")
			.lead(Icon::Download)
			.on_click(|app: &mut Kraken| {
				super::dialog::open(app, Form::Clone);
			}),
	);
	items.push(
		MenuItem::new("Create repository…")
			.lead(Icon::Plus)
			.on_click(|app: &mut Kraken| {
				super::dialog::open(app, Form::InitRepo);
			}),
	);
	let recent: Vec<_> = app
		.session
		.settings
		.recent
		.iter()
		.filter(|r| {
			!app
				.session
				.tabs
				.iter()
				.any(|t| t.repo.as_ref().is_some_and(|x| x.root == r.path))
		})
		.take(6)
		.cloned()
		.collect();
	if !recent.is_empty() {
		items.push(MenuItem::separator());
		for r in recent {
			let path = r.path.clone();
			items.push(
				MenuItem::new(r.name)
					.lead(Icon::History)
					.on_click(move |app: &mut Kraken| {
						super::welcome::open_path(app, &path);
					}),
			);
		}
	}
	menus::open_below(app, ev.current, items);
}

/// The pull-mode menu: pulls with the picked mode and remembers it.
fn pull_menu(app: &mut Kraken, ev: &mut Event) {
	let current = app.session.settings.pull_mode;
	let items = PullMode::ALL
		.into_iter()
		.map(|mode| {
			let item = MenuItem::new(mode.label()).on_click(move |app: &mut Kraken| {
				app.session.set_pull_mode(mode);
				app.render();
			});
			if mode == current {
				item.lead(Icon::Check)
			} else {
				item.lead(Icon::Pull)
			}
		})
		.collect();
	menus::open_below(app, ev.current, items);
}

/// More actions: fetch, LFS operations, git-flow, patches.
fn more_menu(app: &mut Kraken, ev: &mut Event) {
	let mut items = vec![
		MenuItem::new("Fetch all remotes")
			.lead(Icon::Fetch)
			.on_click(|app: &mut Kraken| {
				app.session.fetch();
				app.render();
			}),
		MenuItem::new("Create branch…")
			.lead(Icon::Branch)
			.sub("⌘B")
			.on_click(new_branch),
		MenuItem::new("Stash changes")
			.lead(Icon::Stash)
			.on_click(|app: &mut Kraken| {
				app.session.run(Op::Stash(None));
				app.render();
			}),
		MenuItem::new("Add remote…")
			.lead(Icon::Globe)
			.on_click(|app: &mut Kraken| {
				super::dialog::open(app, Form::AddRemote);
			}),
		MenuItem::separator(),
	];
	for lfs in LfsOp::ALL {
		items.push(
			MenuItem::new(format!("LFS {}", lfs.as_str()))
				.lead(Icon::Database)
				.on_click(move |app: &mut Kraken| {
					app.session.run(Op::Lfs(lfs));
					app.render();
				}),
		);
	}
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new("Open in external terminal")
			.lead(Icon::Terminal)
			.on_click(|app: &mut Kraken| {
				super::menus::external_terminal(app);
			}),
	);
	items.push(
		MenuItem::new("Open in external editor")
			.lead(Icon::Open)
			.on_click(|app: &mut Kraken| {
				super::menus::external_editor(app, None);
			}),
	);
	let staged = app
		.session
		.repo()
		.is_some_and(|r| r.snap.working.staged().next().is_some());
	if staged {
		items.push(
			MenuItem::new("View staged changes")
				.lead(Icon::Diff)
				.on_click(|app: &mut Kraken| {
					app.session.with_repo(|repo, _| repo.select_wip());
					let _ = Scope::Staged;
					app.render();
				}),
		);
	}
	menus::open_below(app, ev.current, items);
}
