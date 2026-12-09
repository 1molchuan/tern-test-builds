//! A git block's toolbar, a row across the top of the block.
//!
//! It shows the checked-out branch (with ahead / behind; a click switches
//! branches),
//! the sync group (fetch, pull with its mode menu, push), undo / redo and
//! quick actions (new branch, stash, pop, more), as compact icon buttons in
//! `.gb-tools`. Fetch, pull and push spin while they run.

use stencil_git::{
	model::{Head, LfsOp, PullMode, short},
	ops::Op,
	repo::{PendingKind, RepoSession},
};
use stencil_i18n::tr;
use stencil_kit::MenuItem;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, NodeId, Ui, ui};

use super::{Origin, dialog::Form, menus, view, view_mut};
use crate::view::Tern;

/// Mounted toolbar refs.
#[derive(Clone, Debug, Default)]
pub struct Toolbar {
	/// Back to the repository the block showed before (hidden when none).
	back:    NodeId,
	/// The branch button.
	branch:  NodeId,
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
	/// The action group (branch, stash, pop, more).
	actions: NodeId,
	/// What the toolbar last showed.
	shown:   Option<Tools>,
}

/// What the branch button and the counts show.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Tools {
	/// The repository Back returns to (its name).
	back: Option<String>,
	/// HEAD's label and whether detached.
	head: Option<(String, bool)>,
	/// Ahead / behind the upstream.
	ab:   (u32, u32),
	/// Whether fetch, pull and push are running.
	busy: (bool, bool, bool),
	/// Undo / redo available.
	undo: (bool, bool),
}

/// Runs `f` with git block `id`'s repository, from that block.
fn act(app: &mut Tern, id: u64, f: impl FnOnce(&mut Tern, &Origin)) {
	if let Some(origin) = Origin::block(app, id) {
		f(app, &origin);
	}
}

/// Mounts git block `id`'s toolbar controls into its `.gb-tools`.
pub fn mount(app: &mut Tern, id: u64) {
	let Some(host) = view(app, id).map(|v| v.regions.toolbar) else {
		return;
	};
	let ui = &mut app.ui;
	let r = ui!(ui, host =>
		<div class="gb-tb-root" style="display:contents">
			<button ref=back class="icon-btn gb-tb gone" aria-label={tr!("git.toolbar.back")}
				on:click={move |app: &mut Tern, _| super::back(app, id)}><i:back/></button>
			<button ref=branch class="gb-tb-branch" title={tr!("git.toolbar.switch_branch")}
				on:click={move |app: &mut Tern, _| act(app, id, super::palette::branches)}/>
			<div class="gb-grp" role="group" aria-label={tr!("git.toolbar.sync")}>
				<button ref=fetch class="icon-btn gb-tb sy" aria-label={tr!("git.toolbar.fetch_all_remotes")} title={tr!("git.toolbar.fetch_all_remotes")}
					on:click={move |app: &mut Tern, _| act(app, id, |app, origin| { app.session.repos.fetch(&origin.root); app.render(); })}><i:fetch/></button>
				<button ref=pull class="icon-btn gb-tb sy" aria-label={tr!("git.toolbar.pull")} title={tr!("git.toolbar.pull")}
					on:click={move |app: &mut Tern, _| act(app, id, |app, origin| { app.session.repos.pull(&origin.root, None); app.render(); })}><i:pull/></button>
				<button class="icon-btn gb-tb sy chev" aria-label={tr!("git.toolbar.pull_options")} title={tr!("git.toolbar.pull_options")}
					on:click={move |app: &mut Tern, ev| pull_menu(app, id, ev)}><i:chev/></button>
				<button ref=push class="icon-btn gb-tb sy" aria-label={tr!("git.toolbar.push")} title={tr!("git.toolbar.push")}
					on:click={move |app: &mut Tern, _| act(app, id, |app, origin| { super::run(app, origin, Op::Push { force: false }); app.render(); })}><i:push/></button>
			</div>
			<div class="gb-grp" role="group" aria-label={tr!("git.toolbar.history")}>
				<button ref=undo class="icon-btn gb-tb" aria-label={tr!("git.toolbar.undo")} title={super::titled(&tr!("git.toolbar.undo"), crate::view::keymap::GitKey::Undo)}
					on:click={move |app: &mut Tern, _| act(app, id, undo)}><i:undo/></button>
				<button ref=redo class="icon-btn gb-tb" aria-label={tr!("git.toolbar.redo")} title={super::titled(&tr!("git.toolbar.redo"), crate::view::keymap::GitKey::Redo)}
					on:click={move |app: &mut Tern, _| act(app, id, redo)}><i:redo/></button>
			</div>
			<div ref=actions class="gb-grp" role="group" aria-label={tr!("git.toolbar.actions")}>
				<button class="icon-btn gb-tb" aria-label={tr!("git.toolbar.new_branch")} title={super::titled(&tr!("git.toolbar.new_branch"), crate::view::keymap::GitKey::NewBranch)}
					on:click={move |app: &mut Tern, _| act(app, id, new_branch)}><i:branch/></button>
				<button class="icon-btn gb-tb" aria-label={tr!("git.toolbar.stash_changes")} title={tr!("git.toolbar.stash_changes")}
					on:click={move |app: &mut Tern, _| act(app, id, |app, origin| { super::run(app, origin, Op::Stash(None)); app.render(); })}><i:stash/></button>
				<button class="icon-btn gb-tb" aria-label={tr!("git.toolbar.pop_stash")} title={tr!("git.toolbar.pop_stash")}
					on:click={move |app: &mut Tern, _| act(app, id, |app, origin| { super::run(app, origin, Op::StashPop(0)); app.render(); })}><i:rewind/></button>
				<button class="icon-btn gb-tb" aria-label={tr!("git.toolbar.more_actions")} title={tr!("git.toolbar.more_actions")}
					on:click={move |app: &mut Tern, ev| more_menu(app, id, ev)}><i:more/></button>
			</div>
		</div>
	);
	stencil_kit::Toolbar::attach(ui, r.root);
	let toolbar = Toolbar {
		back:    r.back,
		branch:  r.branch,
		fetch:   r.fetch,
		pull:    r.pull,
		push:    r.push,
		undo:    r.undo,
		redo:    r.redo,
		actions: r.actions,
		shown:   None,
	};
	if let Some(view) = view_mut(app, id) {
		view.toolbar = toolbar;
	}
}

/// What git block `id`'s toolbar shows.
fn tools(app: &Tern, id: u64) -> Tools {
	let repo = super::repo(app, id);
	let head = repo.map(|r| match &r.snap.head {
		Head::Branch { name, .. } => (name.clone(), false),
		Head::Detached { oid } => (short(oid).to_owned(), true),
	});
	let ab = repo
		.and_then(|r| r.snap.branches.iter().find(|b| b.current))
		.map_or_default(|b| (b.ahead, b.behind));
	let busy = repo.map_or_default(sync_running);
	let undo = repo.map_or_default(|r| (!r.undo.is_empty(), !r.redo.is_empty()));
	let back = app
		.session
		.pane(id)
		.and_then(|p| p.git()?.back.last())
		.map(|root| {
			root
				.file_name()
				.map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned())
		});
	Tools { back, head, ab, busy, undo }
}

/// Whether this repository's fetch, pull and push controls are busy, in that
/// order.
pub(super) fn sync_running(repo: &RepoSession) -> (bool, bool, bool) {
	let (mut fetch, mut pull, mut push) = (false, false, false);
	for p in &repo.running {
		match repo.pending_kind(p.ticket) {
			Some(PendingKind::Fetch) => fetch = true,
			Some(PendingKind::Pull) => pull = true,
			Some(PendingKind::Push | PendingKind::PushTag | PendingKind::CommitAndPush) => {
				push = true;
			},
			_ => {},
		}
	}
	(fetch, pull, push)
}

/// Syncs git block `id`'s branch, counts and states.
pub fn sync(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("git_toolbar_sync", id).entered();
	super::pages::sync(app, id);
	let next = tools(app, id);
	let Some(t) = view(app, id).map(|v| v.toolbar.clone()) else {
		return;
	};
	if t.shown.as_ref() == Some(&next) {
		return;
	}
	let ui = &mut app.ui;
	ui.toggle_class(t.back, "gone", next.back.is_none());
	if let Some(name) = &next.back {
		ui.set_attr(t.back, "title", tr!("git.toolbar.back_to_name", name = name));
	}
	ui.clear_children(t.branch);
	ui.toggle_class(t.branch, "gone", next.head.is_none());
	if let Some((head, detached)) = &next.head {
		ui.toggle_class(t.branch, "detached", *detached);
		ui!(ui, t.branch => <i:branch/>);
		ui!(ui, t.branch => <span class="nm">{head.clone()}</span>);
		if next.ab != (0, 0) {
			let ab = ui!(ui, t.branch => <span class="ab"/>).root;
			if next.ab.0 > 0 {
				ui!(ui, ab => <span>"↑"<b>{next.ab.0.to_string()}</b></span>);
			}
			if next.ab.1 > 0 {
				ui!(ui, ab => <span>"↓"<b>{next.ab.1.to_string()}</b></span>);
			}
		}
	}
	let (fetch, pull, push) = next.busy;
	ui.toggle_class(t.fetch, "busy", fetch);
	ui.toggle_class(t.pull, "busy", pull);
	ui.toggle_class(t.push, "busy", push);
	set_count(ui, t.pull, next.ab.1);
	set_count(ui, t.push, next.ab.0);
	let has_repo = next.head.is_some();
	for node in [t.fetch, t.pull, t.push] {
		ui.set_attr(node, "disabled", !has_repo);
	}
	ui.set_attr(t.undo, "disabled", !next.undo.0);
	ui.set_attr(t.redo, "disabled", !next.undo.1);
	ui.toggle_class(t.actions, "no-repo", !has_repo);
	if let Some(view) = view_mut(app, id) {
		view.toolbar.shown = Some(next);
	}
}

/// Shows `n` after a sync button's icon (nothing for 0).
fn set_count(ui: &mut Ui<Tern>, button: NodeId, n: u32) {
	for child in ui.children(button).to_vec() {
		if ui.has_class(child, "n") {
			ui.remove(child);
		}
	}
	if n > 0 {
		ui!(ui, button => <span class="n">{n.to_string()}</span>);
	}
}

/// Undoes the newest recorded operation in `origin`'s repository.
pub fn undo(app: &mut Tern, origin: &Origin) {
	app.session
		.repos
		.with(&origin.root, |repo, notes| repo.undo(notes));
	app.render();
}

/// Redoes the newest undone operation in `origin`'s repository.
pub fn redo(app: &mut Tern, origin: &Origin) {
	app.session
		.repos
		.with(&origin.root, |repo, notes| repo.redo(notes));
	app.render();
}

/// Opens the new-branch form at `HEAD` (or the selected commit) of
/// `origin`'s repository.
pub fn new_branch(app: &mut Tern, origin: &Origin) {
	let Some(repo) = app.session.repos.get(&origin.root) else {
		return;
	};
	let at = repo.sel.commit().map(str::to_owned);
	super::dialog::open(app, origin, Form::CreateBranch { at });
}

/// Git block `id`'s pull-mode menu: pulls with the picked mode and
/// remembers it.
fn pull_menu(app: &mut Tern, id: u64, ev: &Event) {
	let Some(origin) = Origin::block(app, id) else {
		return;
	};
	let current = app.session.settings.git.pull_mode;
	let items = PullMode::ALL
		.into_iter()
		.map(|mode| {
			let origin = origin.clone();
			let item = MenuItem::new(mode.label()).on_click(move |app: &mut Tern| {
				app.session.settings.git.pull_mode = mode;
				app.session.save_settings();
				app.session.repos.pull(&origin.root, Some(mode));
				app.render();
			});
			if mode == current {
				item.lead(Icon::Check)
			} else {
				item.lead(Icon::Pull)
			}
		})
		.collect();
	menus::toggle_below(app, ev.current, items);
}

/// Git block `id`'s more actions: fetch, new branch, stash, add remote,
/// LFS operations, the repository in a terminal or an external editor, the
/// staged changes.
fn more_menu(app: &mut Tern, id: u64, ev: &Event) {
	let Some(origin) = Origin::block(app, id) else {
		return;
	};
	let o = origin.clone();
	let mut items = vec![
		MenuItem::new(tr!("git.toolbar.fetch_all_remotes"))
			.lead(Icon::Fetch)
			.on_click(move |app: &mut Tern| {
				app.session.repos.fetch(&o.root);
				app.render();
			}),
	];
	let o = origin.clone();
	items.push(
		MenuItem::new(tr!("git.toolbar.create_branch"))
			.lead(Icon::Branch)
			.sub(crate::view::menus::chord(&crate::view::keymap::shown_caps(
				&crate::view::keymap::Action::Git(crate::view::keymap::GitKey::NewBranch),
			)))
			.on_click(move |app: &mut Tern| new_branch(app, &o)),
	);
	let o = origin.clone();
	items.push(
		MenuItem::new(tr!("git.toolbar.stash_changes"))
			.lead(Icon::Stash)
			.on_click(move |app: &mut Tern| {
				super::run(app, &o, Op::Stash(None));
				app.render();
			}),
	);
	let o = origin.clone();
	items.push(
		MenuItem::new(tr!("git.toolbar.add_remote"))
			.lead(Icon::Globe)
			.on_click(move |app: &mut Tern| super::dialog::open(app, &o, Form::AddRemote)),
	);
	items.push(MenuItem::separator());
	for lfs in LfsOp::ALL {
		let o = origin.clone();
		items.push(
			MenuItem::new(format!("LFS {}", lfs.as_str()))
				.lead(Icon::Database)
				.on_click(move |app: &mut Tern| {
					super::run(app, &o, Op::Lfs(lfs));
					app.render();
				}),
		);
	}
	items.push(MenuItem::separator());
	let o = origin.clone();
	items.push(
		MenuItem::new(tr!("git.toolbar.open_terminal_here"))
			.lead(Icon::Terminal)
			.on_click(move |app: &mut Tern| menus::external_terminal(app, &o, None)),
	);
	#[cfg(desktop)]
	if menus::here(&origin) {
		let o = origin.clone();
		items.push(
			MenuItem::new(tr!("git.toolbar.open_in_external_editor"))
				.lead(Icon::Open)
				.on_click(move |app: &mut Tern| menus::external_editor(app, &o, None)),
		);
	}
	let staged = app
		.session
		.repos
		.get(&origin.root)
		.is_some_and(|r| r.snap.working.staged().next().is_some());
	if staged {
		items.push(
			MenuItem::new(tr!("git.toolbar.view_staged_changes"))
				.lead(Icon::Diff)
				.on_click(move |app: &mut Tern| {
					app.session
						.repos
						.with(&origin.root, |repo, _| repo.select_wip());
					super::changes::show(app, &origin);
					app.render();
				}),
		);
	}
	menus::toggle_below(app, ev.current, items);
}
