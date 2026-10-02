//! Git blocks: a repository's commit graph, commit inspector and diff
//! surface in a pane among the terminals, and the Files pane's Changes and
//! Refs tabs.
//!
//! A git block ([`GitBlock`](crate::session::git::GitBlock)) shows the
//! repository at its root: the graph ([`graph`]) with the inspector sheet
//! beside it ([`inspector`], the selected commits) and the diff surface
//! expanded over the graph ([`diff`], the whole file at a revision in
//! [`editor`]), under its toolbar ([`toolbar`]: branch, fetch, pull, push,
//! stash, undo), a row across the top of the block. Back / forward
//! through selections and diffs is [`travel`], the commit peek [`peek`],
//! dragging refs onto each other [`refdrag`].
//!
//! The working tree is not in the block: selecting its row in the graph
//! shows the Files pane's Changes tab ([`changes`]: staging and the commit
//! composer), and the ref digest is its Refs tab ([`refs`]); both follow the
//! focused block's repository, else the focused pane's checkout
//! ([`focused_root`]). Form dialogs ([`dialog`]), context menus
//! ([`menus`]) and the palette's git rows ([`palette`]) act on a repository
//! ([`Origin`]).
//!
//! State: one [`RepoSession`] per repository in [`Session::repos`]
//! (shared by every block and tab showing it); each block's mounted view is
//! a [`GitView`] in the stage; what all of them share is [`Git`].
//!
//! Keyboard: a block's commit list is its focus home ([`focus`]); the
//! graph's, inspector's and file lists' keys are in their modules, the
//! window-level git keys in `view/keys/git.rs`. Transients (dialogs, the
//! peek, menus) return focus where they found it
//! ([`return_focus`](super::stage::return_focus)).
//!
//! [`Session::repos`]: crate::session::Session::repos

pub mod avatar;
pub mod changes;
pub mod dialog;
pub mod diff;
pub mod editor;
pub mod fmt;
pub mod graph;
pub mod inspector;
pub mod menus;
pub mod palette;
pub mod pathpick;
pub mod peek;
pub mod refdrag;
pub mod refs;
pub mod toolbar;
pub mod travel;

use std::{
	cell::RefCell,
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use stencil_git::{
	notes::Notes,
	ops::Op,
	repo::{RepoSession, Selection},
	repos::Opening,
	settings::GitSettings,
};
use stencil_kit::{Theme, ToastLevel};
use stencil_ui::{Event, NodeId, Ui, css::Length, ui};

use super::Tern;
use crate::session::Toast;

/// Narrowest inspector (px).
const INSPECTOR_MIN: f32 = 280.0;
/// Widest inspector as a fraction of the block.
const INSPECTOR_MAX: f32 = 0.6;
/// How often the repositories on screen re-read their status while the
/// window has focus (ms).
const POLL_MS: f64 = 2500.0;
/// How often the auto-fetch clocks are checked (ms).
const AUTO_FETCH_CHECK_MS: f64 = 30_000.0;
/// Repositories kept open after the views stop following them ([`follow`]):
/// moving focus between tabs in a few checkouts finds them open instead of
/// starting each one's worker, watcher and first read again.
const KEPT: usize = 4;
/// How long a [`focused_root`] lookup is reused: bounds how late a `git
/// init` or clone made outside Tern, or a `.git` removed outside it, shows.
const ROOT_TTL: Duration = Duration::from_secs(2);

/// What every git block and the Files tabs share.
pub struct Git {
	/// Author pictures.
	pub avatars: avatar::Avatars,
	/// The open form dialog.
	pub dialog:  dialog::Dialog,
	/// The open commit peek.
	pub peek:    peek::PeekView,
	/// A branch or tag being pressed or dragged.
	pub drag:    Option<refdrag::RefDrag>,
	/// A ref drag just ended (swallows the click that follows).
	pub dragged: bool,
	/// The Files pane's Changes tab.
	pub changes: changes::Changes,
	/// The Files pane's Refs tab.
	pub refs:    refs::Refs,
	/// The repositories the Files pane's git tabs and the Git settings page
	/// followed last, newest first (at most [`KEPT`]): they stay open.
	followed:    Vec<PathBuf>,
	/// The last [`focused_root`] lookup in a local pane's directory.
	root:        RefCell<Option<RootLookup>>,
}

/// A [`focused_root`] lookup in a local pane's directory.
struct RootLookup {
	/// The pane's directory.
	cwd:   PathBuf,
	/// [`Session::checkout_epoch`](crate::session::Session::checkout_epoch)
	/// then.
	epoch: u64,
	/// When it was made.
	at:    Instant,
	/// The checkout's root, symlinks followed (`None`: outside one).
	root:  Option<PathBuf>,
}

impl Git {
	/// The shared state over `repos`' waker; author pictures are cached
	/// under `cache` (`None`: headless, nothing cached).
	pub fn new(waker: &stencil_git::Waker, cache: Option<PathBuf>) -> Self {
		Self {
			avatars:  avatar::Avatars::new(waker, cache),
			dialog:   dialog::Dialog::default(),
			peek:     peek::PeekView::default(),
			drag:     None,
			dragged:  false,
			changes:  changes::Changes::default(),
			refs:     refs::Refs::default(),
			followed: Vec::new(),
			root:     RefCell::new(None),
		}
	}
}

/// Where a git block's parts mount.
#[derive(Clone, Copy, Debug, Default)]
pub struct Regions {
	/// `.gb`: the block body's content.
	pub root:      NodeId,
	/// `.gb-center`: the graph column (graph, diff surface).
	pub center:    NodeId,
	/// `.gb-graph`: where the graph mounts.
	pub graph:     NodeId,
	/// `.gb-surface`: where the diff surface mounts (over the graph).
	pub surface:   NodeId,
	/// `.gb-inspector`: the right sheet.
	pub inspector: NodeId,
	/// `.gb-tools`: the toolbar row over the graph and inspector.
	pub toolbar:   NodeId,
	/// `.gb-state`: the card shown instead of the graph while the
	/// repository loads or when it cannot open.
	pub state:     NodeId,
}

/// The inspector grip being dragged: pointer x and width at the press.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grip {
	/// Pointer x at the press.
	x0: f32,
	/// Inspector width at the press.
	w0: f32,
}

/// One git block's mounted view.
pub struct GitView {
	/// The block (pane) id.
	pub id:        u64,
	/// The repository root it shows.
	pub root:      PathBuf,
	/// Mount points.
	pub regions:   Regions,
	/// The pane header's toolbar.
	pub toolbar:   toolbar::Toolbar,
	/// The commit graph.
	pub graph:     graph::Graph,
	/// The inspector sheet.
	pub inspector: inspector::Inspector,
	/// The diff surface.
	pub diff:      diff::Diff,
	/// The whole file at a revision.
	pub editor:    editor::Editors,
	/// The back / forward swipe.
	pub travel:    travel::TravelView,
	/// The inspector grip being dragged.
	pub grip:      Option<Grip>,
	/// The parts above have mounted ([`sync`] mounts them once the block
	/// is in the stage).
	mounted:       bool,
	/// The error the repository failed to open with, shown on the state
	/// card.
	failed:        Option<String>,
}

impl GitView {
	/// Why the repository could not open (the state card says so).
	pub fn failed(&self) -> Option<&str> {
		self.failed.as_deref()
	}
}

/// Which repository an action concerns and the git block it came from, if
/// any: menus, dialogs, palette rows and the Files tabs act on a
/// repository; only some need a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
	/// The repository root.
	pub root:  PathBuf,
	/// The git block it came from.
	pub block: Option<u64>,
}

impl Origin {
	/// Git block `id`'s repository, from that block.
	pub fn block(app: &Tern, id: u64) -> Option<Self> {
		root(app, id).map(|root| Self { root, block: Some(id) })
	}

	/// The repository at `root`, from no block.
	pub const fn repo(root: PathBuf) -> Self {
		Self { root, block: None }
	}
}

/// A git block's parts borrowed at once, for code that renders.
pub struct Parts<'a> {
	/// The document.
	pub ui:       &'a mut Ui<Tern>,
	/// The block's view.
	pub view:     &'a mut GitView,
	/// Its repository, once open.
	pub repo:     Option<&'a mut RepoSession>,
	/// The notifications operations report to.
	pub notes:    &'a mut Notes,
	/// The git preferences.
	pub settings: &'a GitSettings,
	/// What every block shares.
	pub git:      &'a mut Git,
	/// The applied theme.
	pub theme:    Theme,
}

/// Mounts git block `id`'s skeleton into its pane `body`; the parts mount
/// at the next [`sync`].
pub fn mount_block(ui: &mut Ui<Tern>, body: NodeId, id: u64, root: PathBuf) -> GitView {
	let _span = tracing::trace_span!("git_mount", id).entered();
	let r = ui!(ui, body =>
		<div class="gb">
			<div ref=toolbar class="gb-tools" role="toolbar" aria-label="Git"/>
			<div class="gb-main">
				<section ref=center class="gb-center">
					<div ref=graph class="gb-graph"/>
					<div ref=surface class="gb-surface"/>
				</section>
				<div class="gb-grip" title="Drag to resize"
					on:pointerdown={move |app: &mut Tern, ev| grip_start(app, id, ev)}
					on:pointermove={move |app: &mut Tern, ev| grip_drag(app, id, ev)}
					on:pointerup={move |app: &mut Tern, ev| grip_end(app, id, ev)}/>
				<aside ref=inspector class="gb-inspector"/>
			</div>
			<div ref=state class="gb-state"/>
		</div>
	);
	// A press anywhere in the block focuses it, as a press on a terminal
	// grid does (its keys, ⌘W and the focus ring follow).
	ui.on(r.root, stencil_ui::EventKind::PointerDown, move |app: &mut Tern, _| {
		if app.session.focus_id() != Some(id) {
			app.session.focus(id);
			app.render();
		}
	});
	GitView {
		id,
		root,
		regions: Regions {
			root:      r.root,
			center:    r.center,
			graph:     r.graph,
			surface:   r.surface,
			inspector: r.inspector,
			toolbar:   r.toolbar,
			state:     r.state,
		},
		toolbar: toolbar::Toolbar::default(),
		graph: graph::Graph::default(),
		inspector: inspector::Inspector::default(),
		diff: diff::Diff::default(),
		editor: editor::Editors::default(),
		travel: travel::TravelView::default(),
		grip: None,
		mounted: false,
		failed: None,
	}
}

/// Gives git block `id` the keys: its commit list takes focus unless
/// something in the block (a field, a list, the diff) already holds it
/// (the block's part of [`stage::focus_grid`](super::stage::focus_grid)).
pub fn focus(app: &mut Tern, id: u64) {
	let Some(root) = view(app, id).map(|v| v.regions.root) else {
		return;
	};
	let inside = app
		.ui
		.focused()
		.is_some_and(|f| app.ui.ancestors(f).any(|a| a == root));
	if !inside {
		graph::focus(app, id);
	}
}

/// The control under a region that had focus before the region rebuilt
/// ([`keep`], [`refocus`]).
pub struct Kept {
	/// Its place among the region's focusables.
	index: usize,
	/// Its `aria-label`, else its text.
	name:  String,
}

/// The name [`refocus`] finds a control by again.
fn control_name(ui: &Ui<Tern>, node: NodeId) -> String {
	ui.attr(node, "aria-label")
		.and_then(|v| v.text().map(|t| t.into_owned()))
		.unwrap_or_else(|| ui.text_content(node))
}

/// Remembers the focused control under `region` (`None` when focus is
/// elsewhere), before `region` is cleared and rebuilt.
pub fn keep(ui: &mut Ui<Tern>, region: NodeId) -> Option<Kept> {
	let focused = ui.focused()?;
	let index = stencil_kit::focus::focusables(ui, region)
		.iter()
		.position(|&n| n == focused)?;
	Some(Kept { index, name: control_name(ui, focused) })
}

/// Puts focus back on the rebuilt `region`'s control `kept` was (the one
/// with its name, else the one at its place), so a control that rebuilds
/// its own row keeps the keyboard.
pub fn refocus(ui: &mut Ui<Tern>, region: NodeId, kept: Option<Kept>) {
	let Some(kept) = kept else {
		return;
	};
	if ui
		.focused()
		.is_some_and(|f| ui.contains(f) && ui.is_attached(f))
	{
		return;
	}
	let all = stencil_kit::focus::focusables(ui, region);
	let same = all
		.iter()
		.copied()
		.find(|&n| control_name(ui, n) == kept.name);
	let near = all
		.get(kept.index.min(all.len().saturating_sub(1)))
		.copied();
	if let Some(node) = same.or(near) {
		stencil_kit::focus::focus(ui, node);
	}
}

/// Mounts the window-level parts.
///
/// The Changes and Refs tabs' hosts are the
/// Files pane's ([`changes::mount`], [`refs::mount`] run when it mounts),
/// the dialog and peek overlays here; git context menus are Tern's popover
/// menus ([`crate::view::menus`]).
pub fn mount(app: &mut Tern) {
	dialog::mount(app);
	peek::mount(app);
	refdrag::install(app);
	schedule_poll(app);
	schedule_auto_fetch(app);
}

/// The ids of the git blocks in the stage, in mount order.
fn blocks(app: &Tern) -> Vec<u64> {
	app.stage.gits().map(|(id, _)| id).collect()
}

/// Opens every block's repository, mounts blocks new to the stage and
/// syncs every part with its repository, then the window-level parts.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("git_sync").entered();
	for id in blocks(app) {
		retarget(app, id);
		open_repo(app, id);
		let Some(view) = view(app, id) else {
			continue;
		};
		if !view.mounted && view.failed.is_none() {
			if let Some(view) = view_mut(app, id) {
				view.mounted = true;
			}
			toolbar::mount(app, id);
			graph::mount(app, id);
			inspector::mount(app, id);
			diff::mount(app, id);
			travel::mount(app, id);
		}
		sync_layout(app, id);
		if view_mut(app, id).is_some_and(|v| v.mounted) {
			toolbar::sync(app, id);
			graph::sync(app, id);
			inspector::sync(app, id);
			diff::sync(app, id);
		}
	}
	changes::sync(app);
	refs::sync(app);
	dialog::sync(app);
	avatar::sync(app);
	for root in tab_roots(app) {
		follow(app, &root);
	}
	app.session.retain_repos(&app.git.followed);
}

/// Notes that a view follows the repository at `root` now: it stays open
/// while among the [`KEPT`] followed last, even once no view shows it.
pub fn follow(app: &mut Tern, root: &Path) {
	let followed = &mut app.git.followed;
	if followed.first().is_some_and(|r| r == root) {
		return;
	}
	followed.retain(|r| r != root);
	followed.insert(0, root.to_path_buf());
	followed.truncate(KEPT);
}

/// The repositories the Files pane's Changes and Refs tabs opened (roots as
/// the repositories resolved them, which may differ from the followed
/// directory's spelling through symlinks).
fn tab_roots(app: &Tern) -> Vec<PathBuf> {
	[&app.git.changes.root, &app.git.refs.root]
		.into_iter()
		.flatten()
		.cloned()
		.collect()
}

/// Mounts block `id`'s view afresh when its block went to another
/// repository ([`navigate`], [`back`], another window) since it mounted.
fn retarget(app: &mut Tern, id: u64) {
	let (Some(want), Some(view)) = (root(app, id), view(app, id)) else {
		return;
	};
	if view.root == want {
		return;
	}
	let old = view.regions.root;
	let Some(body) = app.ui.parent(old) else {
		return;
	};
	app.ui.remove(old);
	let fresh = mount_block(&mut app.ui, body, id, want);
	// First in the body: the cards and the veil stack over it.
	let first = app.ui.children(body).first().copied();
	app.ui.insert_before(body, fresh.regions.root, first);
	if let Some(view) = view_mut(app, id) {
		*view = fresh;
	}
}

/// Takes git block `id` to the repository at `root` (a linked worktree),
/// in place; its toolbar's Back returns.
pub fn navigate(app: &mut Tern, id: u64, root: &Path) {
	let Ok(root) = block_root(app, root) else {
		return;
	};
	app.session.navigate_git(id, root);
	app.session.focus(id);
	app.render();
}

/// Takes git block `id` back to the repository it showed before
/// [`navigate`].
pub fn back(app: &mut Tern, id: u64) {
	app.session.git_back(id);
	app.render();
}

/// Where a block on `dir` goes: its repository's root once known, else
/// `dir` itself while its worktree is found (the block moves to the root
/// then, [`open_repo`]).
///
/// # Errors
/// `dir` is known not to be in a repository: why.
pub fn block_root(app: &mut Tern, dir: &Path) -> Result<PathBuf, String> {
	match app.session.repos.open(dir) {
		Opening::Open(root) => Ok(root),
		Opening::Finding => Ok(dir.to_path_buf()),
		Opening::Failed(error) => Err(error),
	}
}

/// Opens block `id`'s repository in the session's repositories unless it
/// is open (or failed to open before); a block opened on a directory
/// inside a worktree, or spelled through a symlink, moves to the
/// worktree's root once it is found.
fn open_repo(app: &mut Tern, id: u64) {
	let Some(view) = view(app, id) else {
		return;
	};
	if view.failed.is_some() || app.session.repos.get(&view.root).is_some() {
		return;
	}
	let root = view.root.clone();
	match app.session.repos.open(&root) {
		Opening::Open(found) if found != root => {
			app.session.resolve_git(id, found);
			retarget(app, id);
		},
		Opening::Open(_) => {
			tracing::debug!(id, path = %root.display(), "repository attached to the git block");
		},
		Opening::Finding => {},
		Opening::Failed(error) => {
			tracing::warn!(id, path = %root.display(), error = %error, "cannot attach the repository");
			if let Some(view) = view_mut(app, id) {
				view.failed = Some(error);
			}
		},
	}
}

/// Shows or hides the inspector, the diff surface and the state card of
/// block `id`, and sizes the inspector.
fn sync_layout(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("git_layout", id).entered();
	let width = app.session.settings.git.inspector_width;
	let Tern { ui, session, stage, .. } = app;
	let Some(view) = stage.git(id) else {
		return;
	};
	let repo = session.repos.get(&view.root);
	let inspector = repo.is_some_and(|r| matches!(r.sel, Selection::Commits { .. }));
	let surface = repo.is_some_and(|r| r.open.is_some());
	let (root, state) = (view.regions.root, view.regions.state);
	ui.toggle_class(root, "insp-open", inspector);
	ui.toggle_class(root, "surface-open", surface);
	ui.style(root).var("--insp", Length::Px(width));
	let card = match (&view.failed, repo) {
		(Some(error), _) => Some(("Not a git repository", error.clone())),
		(None, Some(r)) if !r.ready => {
			Some(("Reading the repository…", view.root.display().to_string()))
		},
		(None, None) => Some(("Opening the repository…", view.root.display().to_string())),
		_ => None,
	};
	ui.toggle_class(root, "stated", card.is_some());
	ui.clear_children(state);
	if let Some((title, sub)) = card {
		ui!(ui, state =>
			<div class="gb-card">
				<div class="gb-card-t">{title}</div>
				<div class="gb-card-s">{sub}</div>
			</div>
		);
	}
}

/// Applies background results the views poll for (streamed diffs, author
/// pictures).
pub fn poll(app: &mut Tern) {
	let _span = tracing::trace_span!("git_poll").entered();
	for id in blocks(app) {
		diff::poll(app, id);
	}
	if app.git.avatars.poll(&mut app.ui) {
		app.render();
	}
}

/// Advances per-frame work (the graph's scroll fill, file view caret
/// blink, media playback); returns whether another frame is wanted.
pub fn tick(app: &mut Tern, now_ms: f64) -> bool {
	let _span = tracing::trace_span!("git_tick").entered();
	let mut more = false;
	for id in blocks(app) {
		graph::tick(app, id);
		more |= editor::tick(app, id, now_ms);
		more |= diff::media::tick(app, id, now_ms);
	}
	more
}

/// Before the window brings the native side in step: fits the diff
/// surfaces to their size.
pub fn host_sync(app: &mut Tern) {
	let _span = tracing::trace_span!("git_host_sync").entered();
	for id in blocks(app) {
		diff::refit(app, id);
	}
}

/// The theme changed: the graphs repaint their lanes.
pub fn theme_changed(app: &mut Tern) {
	for id in blocks(app) {
		graph::theme_changed(app, id);
	}
}

/// The window gained or lost key focus: re-read the repositories on screen,
/// or cancel a ref drag.
pub fn window_focus(app: &mut Tern, focused: bool) {
	if focused {
		refresh_shown(app);
	} else {
		refdrag::cancel(app);
	}
}

/// Re-reads the repositories the blocks and the Files tabs show.
fn refresh_shown(app: &mut Tern) {
	let mut roots: Vec<PathBuf> = app.stage.gits().map(|(_, v)| v.root.clone()).collect();
	roots.extend(tab_roots(app));
	roots.sort();
	roots.dedup();
	for root in roots {
		app.session.repos.refresh(&root);
	}
}

/// Re-reads the repositories on screen every [`POLL_MS`] while the window
/// has focus.
fn schedule_poll(app: &mut Tern) {
	app.ui.after(POLL_MS, |app: &mut Tern| {
		if app.session.window_focused {
			refresh_shown(app);
		}
		schedule_poll(app);
	});
}

/// Checks the auto-fetch clocks every [`AUTO_FETCH_CHECK_MS`].
fn schedule_auto_fetch(app: &mut Tern) {
	app.ui.after(AUTO_FETCH_CHECK_MS, |app: &mut Tern| {
		app.session.repos.auto_fetch();
		app.render();
		schedule_auto_fetch(app);
	});
}

/// Starts dragging block `id`'s inspector grip.
fn grip_start(app: &mut Tern, id: u64, ev: &mut Event) {
	let w0 = app.session.settings.git.inspector_width;
	let Some(view) = view_mut(app, id) else {
		return;
	};
	view.grip = Some(Grip { x0: ev.x, w0 });
	app.ui.set_pointer_capture(ev.current);
	app.ui.add_class(ev.current, "dragging");
	ev.prevent();
	ev.stop();
}

/// Follows the pointer while block `id`'s grip is held.
fn grip_drag(app: &mut Tern, id: u64, ev: &Event) {
	let Some(view) = view(app, id) else {
		return;
	};
	let (Some(Grip { x0, w0 }), root) = (view.grip, view.regions.root) else {
		return;
	};
	let block = app.ui.rect(root);
	let max = (block.w * INSPECTOR_MAX).max(INSPECTOR_MIN);
	app.session.settings.git.inspector_width = (w0 + x0 - ev.x).clamp(INSPECTOR_MIN, max).round();
	sync_layout(app, id);
}

/// Ends block `id`'s grip drag and keeps the width.
fn grip_end(app: &mut Tern, id: u64, ev: &Event) {
	if view_mut(app, id).and_then(|v| v.grip.take()).is_none() {
		return;
	}
	app.ui.remove_class(ev.current, "dragging");
	app.session.save_settings();
	app.render();
}

/// Shows a git block on the focused pane's checkout (New git block): the
/// tab's block on it, else a new one beside; outside a checkout, a toast
/// says so.
pub fn open(app: &mut Tern) {
	let Some(pane) = app.session.focused() else {
		return;
	};
	let cwd = pane.cwd.clone();
	// A fresh lookup: a checkout made outside Tern a moment ago is not
	// reported missing.
	app.git.root.take();
	let found = focused_root(app)
		.ok_or_else(|| format!("{} is not inside a git repository", cwd.display()))
		.and_then(|dir| block_root(app, &dir));
	match found {
		Ok(root) => {
			let id = block_for(app, &root).unwrap_or_else(|| app.session.open_git(root));
			app.session.focus(id);
		},
		Err(error) => app.session.toasts.push(Toast {
			level: ToastLevel::Info,
			text:  String::from("Not a git repository"),
			sub:   error,
			pane:  None,
		}),
	}
	app.render();
}

/// Git block `id`'s view.
pub fn view(app: &Tern, id: u64) -> Option<&GitView> {
	app.stage.git(id)
}

/// Git block `id`'s view, mutably.
pub fn view_mut(app: &mut Tern, id: u64) -> Option<&mut GitView> {
	app.stage.git_mut(id)
}

/// The repository root git block `id` shows.
pub fn root(app: &Tern, id: u64) -> Option<PathBuf> {
	app.session.pane(id)?.git().map(|g| g.root.clone())
}

/// The repository git block `id` shows, once open.
pub fn repo(app: &Tern, id: u64) -> Option<&RepoSession> {
	let pane = app.session.pane(id)?;
	app.session.repos.get(&pane.git()?.root)
}

/// The repository git block `id` shows, mutably.
pub fn repo_mut(app: &mut Tern, id: u64) -> Option<&mut RepoSession> {
	let root = root(app, id)?;
	app.session.repos.get_mut(&root)
}

/// Runs `f` on git block `id`'s repository and the notifications.
pub fn with_repo(app: &mut Tern, id: u64, f: impl FnOnce(&mut RepoSession, &mut Notes)) {
	if let Some(root) = root(app, id) {
		app.session.repos.with(&root, f);
	}
}

/// Runs `op` in `origin`'s repository.
pub fn run(app: &mut Tern, origin: &Origin, op: Op) {
	app.session.repos.run(&origin.root, op);
}

/// The repository the Files pane's Changes and Refs tabs follow: the
/// focused git block's, else the checkout holding the focused pane's
/// directory on this machine. The checkout lookup is reused for the same
/// directory for [`ROOT_TTL`], until Tern runs a command or creates a
/// repository.
pub fn focused_root(app: &Tern) -> Option<PathBuf> {
	let pane = app.session.focused()?;
	if let Some(block) = pane.git() {
		return Some(block.root.clone());
	}
	if crate::session::hosts::host_of(pane.id) != crate::session::hosts::LOCAL {
		return None;
	}
	let epoch = app.session.checkout_epoch();
	let fresh = |l: &&RootLookup| l.epoch == epoch && l.cwd == pane.cwd && l.at.elapsed() < ROOT_TTL;
	if let Some(hit) = app.git.root.borrow().as_ref().filter(fresh) {
		return hit.root.clone();
	}
	// Spelled as the repositories resolve roots (symlinks followed), so it
	// matches the blocks' roots.
	let root =
		crate::gitinfo::root_of(&pane.cwd).map(|root| dunce::canonicalize(&root).unwrap_or(root));
	*app.git.root.borrow_mut() =
		Some(RootLookup { cwd: pane.cwd.clone(), epoch, at: Instant::now(), root: root.clone() });
	root
}

/// A git block on `root` in the active tab, the focused one first.
pub fn block_for(app: &Tern, root: &Path) -> Option<u64> {
	app.session.git_blocks(root).first().copied()
}

/// A git block on `root` to show something in: the active tab's, else a
/// new one beside the focused pane. `None` when `root` is known not to be a
/// repository.
pub fn reveal(app: &mut Tern, root: &Path) -> Option<u64> {
	let root = block_root(app, root).ok()?;
	if let Some(id) = block_for(app, &root) {
		return Some(id);
	}
	let focus = app.session.focus_id();
	let id = app.session.open_git(root);
	// The new block shows beside; the pane the request came from keeps
	// focus.
	if let Some(focus) = focus {
		app.session.focus(focus);
	}
	Some(id)
}

/// Git block `id`'s parts borrowed at once.
pub fn parts(app: &mut Tern, id: u64) -> Option<Parts<'_>> {
	let Tern { ui, session, stage, git, theme, .. } = app;
	let view = stage.git_mut(id)?;
	let settings = &session.settings.git;
	let (repo, notes) = session.repos.split(&view.root);
	Some(Parts { ui, view, repo, notes, settings, git, theme: *theme })
}
