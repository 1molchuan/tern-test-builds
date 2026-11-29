//! Files on the phone (`html.tn-phone`; `.fb` in `styles/files.css`): a page
//! you go to, opened where you already are, one folder per page.
//!
//! On the phone the desktop's tree pane never shows. Files is a page over the
//! focused pane ([`open_here`], the drawer's Files row): it opens at the
//! pane's directory with the folders above it already stacked, so Back walks
//! up to the root and then back to the tab ([`phone_crumbs`] and
//! [`phone_pop`], the one back rule of [`crate::view::phone_nav`]: the edge
//! swipe pops, holding Back lists the stack). It covers the shell's top bar
//! with its own:
//!
//! ```text
//! section#tn-files.fb[aria-label=Files]          (in #panel)
//!   header.fb-nav    ‹ Back (labelled) · title (its menu) · ⋯ (the folder's)
//!   div.fb-loc       host chip and path at the root, else crumbs
//!   div.fb-strip     branch pill (Branches) · All | Changed   (in a checkout)
//!   div.fb-chips     search scopes                          (searching)
//!   div.fb-body      the scroller: div.rows (the folder, virtual) or
//!                    div.fb-list (Changed, results, Branches)
//!   div.fb-bar       search pill · + (or Commit N files…, the select bar,
//!                    the search field and Cancel, the refs filter)
//! ```
//!
//! Rows are 56px ([`rows`]): the name, one fact under it (`+18 −6`,
//! items, `5 changed`, `ignored`), a status letter chip; the file open in the
//! tab wears the selection. Swipes and the long press are in [`gesture`], the
//! menus, sheets and file operations in [`acts`], the Changed scope in
//! [`changed`], the Branches page in [`branches`], search in [`search`].

mod acts;
mod branches;
mod changed;
mod gesture;
mod rows;
mod search;

use std::{
	fmt::Write as _,
	path::{Path, PathBuf},
};

use stencil_files::{
	model::{Load, NodeIx},
	proto::{Prio, rel_of},
};
use stencil_git::repos::{Opening, Place};
use stencil_hash::HashMap;
use stencil_kit::{Segmented, SegmentedHandle, rows as vrows};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, EventKind, Items, Key, NodeId, ui};

use super::Tern;
use crate::{
	filetree::{self, RootKey},
	session::{file::FileRef, hosts},
	view::{phone, phone_nav::Crumb, tabbar},
};

/// A row's height (px): `--tp-row-lg`.
const ROW: f32 = 56.0;
/// Folders on a page whose listings are asked for ahead of a tap.
const PREFETCH: usize = 32;

/// Which files the page lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
	/// The folder's entries.
	#[default]
	All,
	/// Its changed files, grouped by state.
	Changed,
}

/// How the folder's entries sort.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
	/// Folders first, then by name (the tree's order).
	#[default]
	Name,
	/// Folders first, then by extension.
	Kind,
	/// Changed entries first, then by name.
	Changes,
}

/// What lies over the folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Over {
	/// Nothing: the folder.
	#[default]
	Folder,
	/// The Branches page, or one remote's branches over it.
	Branches(Option<String>),
}

/// The page's state and refs (a field of [`super::TreeView`]).
#[derive(Default)]
pub struct Page {
	/// Shows.
	open:               bool,
	/// The pane it covers.
	pane:               u64,
	/// Where it should open, once the root it lies under is known: the
	/// folder, or a file (its folder, its row marked).
	want:               Option<(hosts::HostId, PathBuf)>,
	/// The root the folder is in.
	key:                Option<RootKey>,
	/// The folder shown, relative to the root (empty: the root).
	dir:                Vec<u8>,
	/// What lies over it.
	over:               Over,
	/// All or Changed.
	scope:              Scope,
	/// The entries' order.
	sort:               Sort,
	/// Each folder's scroll offset, kept as it was left.
	scrolls:            HashMap<Vec<u8>, f32>,
	/// The row to flash once it shows (the folder a pop came back from).
	flash:              Option<Vec<u8>>,
	/// A file opened onto (`reveal`): its row wears the selection.
	mark:               Option<Vec<u8>>,
	/// A file just created: it opens once its row lists.
	pub(super) fresh:   Option<Vec<u8>>,
	/// The New sheet's draft while it is open (cleared as the sheet closes).
	draft:              Option<acts::Draft>,
	/// The folder's entries as last listed.
	list:               Vec<rows::Entry>,
	/// What `list` was built from.
	built:              Option<u64>,
	/// What the chrome last showed.
	chrome:             Option<u64>,
	/// What the list host last showed (Changed, results, Branches).
	listed:             Option<u64>,
	/// The rows' mounted elements and their indexes.
	slots:              HashMap<NodeId, usize>,
	/// What each mounted row stands for, for its gestures.
	targets:            HashMap<NodeId, gesture::Target>,
	/// A press, swipe or open swipe.
	pub(super) gesture: gesture::State,
	/// Searching.
	search:             Option<search::Search>,
	/// Select mode: the picked entries (relative to the root), in order.
	picked:             Option<Vec<Vec<u8>>>,
	/// The row being renamed.
	rename:             Option<acts::Rename>,
	/// The open lift (long-press preview and menu).
	lift:               Option<acts::Lift>,
	/// The move or destination picker sheet.
	picker:             Option<acts::Picker>,
	/// The Branches page's filter.
	refs_q:             String,
	/// Mounted parts.
	dom:                Dom,
}

/// The page's mounted parts.
#[derive(Clone, Copy, Default)]
struct Dom {
	/// `section#tn-files`.
	root:   NodeId,
	/// Back.
	back:   NodeId,
	/// Back's label.
	to:     NodeId,
	/// Select All, in Back's place while selecting.
	all:    NodeId,
	/// The title button.
	title:  NodeId,
	/// Its text.
	name:   NodeId,
	/// Its chevron.
	chev:   NodeId,
	/// ⋯.
	more:   NodeId,
	/// Done (selecting, renaming).
	done:   NodeId,
	/// The location line.
	loc:    NodeId,
	/// The git strip.
	strip:  NodeId,
	/// The branch pill.
	branch: NodeId,
	/// Its name.
	br:     NodeId,
	/// Its ahead/behind.
	ab:     NodeId,
	/// All | Changed.
	seg:    Option<SegmentedHandle>,
	/// The search scopes.
	chips:  NodeId,
	/// The scroller.
	body:   NodeId,
	/// The folder's virtual rows.
	items:  NodeId,
	/// The other lists' host.
	list:   NodeId,
	/// The thumb zone.
	bar:    NodeId,
}

/// Whether the page shows.
pub const fn is_open(app: &Tern) -> bool {
	app.tree.phone.open
}

/// Whether the page covers pane `pane`.
pub const fn covers(app: &Tern, pane: u64) -> bool {
	app.tree.phone.open && app.tree.phone.pane == pane
}

/// The drawer's Files row says where Files opens: `studio:/work/stencil`
/// and the git part (`●5 ↑5`); `None` with nothing to follow.
pub fn drawer_meta(app: &Tern) -> Option<String> {
	let (host, dir, _) = filetree::wanted(&app.session)?;
	let root = app
		.session
		.files
		.root()
		.filter(|r| r.key.host == host && dir.starts_with(&r.key.path));
	let path = root.map_or(dir.as_path(), |r| r.key.path.as_path());
	let name = app.session.host(host).map_or_default(|h| h.name.clone());
	let mut text = if name.is_empty() {
		tilde(path)
	} else {
		format!("{name}:{}", tilde(path))
	};
	if let Some(s) = root.and_then(|r| r.summary.as_ref()) {
		let changed = s.modified + s.staged + s.untracked + s.conflicted;
		if changed > 0 {
			let _ = write!(text, " ●{changed}");
		}
		if s.ahead > 0 {
			let _ = write!(text, " ↑{}", s.ahead);
		}
		if s.behind > 0 {
			let _ = write!(text, " ↓{}", s.behind);
		}
	}
	Some(text)
}

/// `path` as the location line spells it.
fn tilde(path: &Path) -> String {
	path.to_string_lossy().replace('\\', "/")
}

/// Opens the page at the focused pane's directory (the drawer's Files row,
/// the palette's Files); the desktop's pane toggles instead.
pub fn open_here(app: &mut Tern) {
	let Some(pane) = app.session.focused() else {
		return;
	};
	let host = hosts::host_of(pane.id);
	let at = match pane.file() {
		Some(f) => (f.file.host, f.file.path.clone()),
		None => (host, pane.dir.path.clone()),
	};
	open_at(app, at.0, &at.1);
}

/// Opens the page at `path` on `host`: a folder, or a file's folder with
/// its row marked.
pub fn open_at(app: &mut Tern, host: hosts::HostId, path: &Path) {
	if !phone::on(app) {
		super::open_dir(app, &FileRef { host, path: path.to_path_buf() });
		return;
	}
	let Some(pane) = app.session.focus_id() else {
		return;
	};
	super::super::menus::close(app);
	let p = &mut app.tree.phone;
	let fresh = !p.open;
	p.open = true;
	p.pane = pane;
	p.want = Some((host, path.to_path_buf()));
	p.over = Over::Folder;
	p.scope = Scope::All;
	p.mark = None;
	p.search = None;
	p.picked = None;
	if fresh {
		p.scrolls.clear();
	}
	filetree::set_shown(&mut app.session, true);
	app.render();
	if fresh {
		let root = app.tree.phone.dom.root;
		push_in(app, root);
	}
}

/// Shows `file`: the page at its folder, its row marked (files-open's Show
/// in Files).
pub fn reveal(app: &mut Tern, file: &FileRef) {
	open_at(app, file.host, &file.path);
}

/// What brings the files page back at a folder with its scroll.
pub type BackTo = Box<dyn FnOnce(&mut Tern)>;

/// Where a file opened from the page goes back to: the folder's name, and
/// what brings the page back at that folder with its scroll (files-open's
/// page Back).
pub fn back_to(app: &Tern) -> (String, BackTo) {
	let p = &app.tree.phone;
	let label = title(app);
	let back = p
		.key
		.clone()
		.map(|key| (key.host, key.path.join(path_of(&p.dir))));
	let scroll = app.ui.node(p.dom.body).scroll[1];
	let dir = p.dir.clone();
	(
		label,
		Box::new(move |app: &mut Tern| {
			if let Some((host, path)) = back {
				open_at(app, host, &path);
				app.tree.phone.scrolls.insert(dir, scroll);
				let body = app.tree.phone.dom.body;
				app.ui.set_scroll(body, 0.0, scroll);
			}
		}),
	)
}

/// Closes the page: the pane shows as it was left.
pub fn close(app: &mut Tern) {
	if shut(app) {
		app.render();
	}
}

/// Closes the page without rendering (a sync finding it gone); whether it
/// was open.
fn shut(app: &mut Tern) -> bool {
	if !app.tree.phone.open {
		return false;
	}
	acts::dismiss(app);
	let p = &mut app.tree.phone;
	p.open = false;
	p.want = None;
	p.over = Over::Folder;
	p.picked = None;
	if p.search.take().is_some() {
		filetree::set_filter(&mut app.session, "");
	}
	gesture::reset(app);
	let html = app.ui.root();
	app.ui.remove_class(html, "fb-on");
	let root = app.tree.phone.dom.root;
	if root != NodeId::default() {
		app.ui.set_attr(root, "hidden", true);
	}
	true
}

/// The levels above the page (root first): the tab, then the root's
/// folder and every folder down to the shown one's parent, then the folder
/// under Branches and Branches under a remote's list.
pub fn phone_crumbs(app: &Tern, _pane: u64) -> Vec<Crumb> {
	let p = &app.tree.phone;
	let mut crumbs = vec![Crumb {
		label: tabbar::active_title(app)
			.unwrap_or_else(|| stencil_i18n::tr!("files_carly.files_phone_mod.tab").into_owned()),
	}];
	let parts = parts(&p.dir);
	let root = root_name(app);
	let folders = std::iter::once(root).chain(parts.iter().map(|s| (*s).to_owned()));
	let mut names: Vec<String> = folders.collect();
	// The shown folder is not above itself, unless something lies over it.
	if p.over == Over::Folder {
		names.pop();
	}
	crumbs.extend(names.into_iter().map(|label| Crumb { label }));
	if matches!(p.over, Over::Branches(Some(_))) {
		crumbs.push(Crumb {
			label: stencil_i18n::tr!("files_carly.files_phone_mod.branches").into_owned(),
		});
	}
	crumbs
}

/// Goes up `levels` of [`phone_crumbs`]: a remote's list, Branches, the
/// folders, then out to the tab.
pub fn phone_pop(app: &mut Tern, _pane: u64, levels: usize) {
	let mut left = levels;
	acts::dismiss(app);
	gesture::reset(app);
	end_modes(app);
	let p = &mut app.tree.phone;
	if left > 0 && matches!(p.over, Over::Branches(Some(_))) {
		p.over = Over::Branches(None);
		left -= 1;
	}
	if left > 0 && p.over != Over::Folder {
		p.over = Over::Folder;
		left -= 1;
	}
	while left > 0 && !p.dir.is_empty() {
		let from = std::mem::take(&mut p.dir);
		let up = parent(&from).to_vec();
		p.flash = Some(from);
		p.dir = up;
		left -= 1;
	}
	if left > 0 {
		close(app);
		return;
	}
	restore_scroll(app);
	app.render();
}

/// Drops search, selection and rename (a navigation leaves them).
fn end_modes(app: &mut Tern) {
	let p = &mut app.tree.phone;
	p.picked = None;
	p.rename = None;
	if p.search.take().is_some() {
		filetree::set_filter(&mut app.session, "");
	}
}

/// Opens folder `rel` (relative to the root): its page pushes in from the
/// right.
pub(super) fn push(app: &mut Tern, rel: Vec<u8>) {
	keep_scroll(app);
	end_modes(app);
	gesture::reset(app);
	let p = &mut app.tree.phone;
	p.dir = rel;
	p.over = Over::Folder;
	p.flash = None;
	restore_scroll(app);
	app.render();
	let body = app.tree.phone.dom.body;
	push_in(app, body);
	let loc = app.tree.phone.dom.loc;
	push_in(app, loc);
}

/// Pushes `over` (Branches) over the folder.
pub(super) fn push_over(app: &mut Tern, over: Over) {
	keep_scroll(app);
	end_modes(app);
	gesture::reset(app);
	app.tree.phone.over = over;
	app.tree.phone.listed = None;
	let body = app.tree.phone.dom.body;
	app.ui.set_scroll(body, 0.0, 0.0);
	app.render();
	push_in(app, body);
}

/// Plays a push's arrival on `node` (`fbPushIn`, `files.css`).
fn push_in(app: &mut Tern, node: NodeId) {
	if node == NodeId::default() {
		return;
	}
	let ui = &mut app.ui;
	ui.remove_class(node, "fb-in");
	ui.flush();
	ui.add_class(node, "fb-in");
}

/// Keeps the shown folder's scroll offset.
fn keep_scroll(app: &mut Tern) {
	let p = &app.tree.phone;
	if p.over != Over::Folder || p.scope != Scope::All {
		return;
	}
	let at = app.ui.node(p.dom.body).scroll[1];
	let dir = p.dir.clone();
	app.tree.phone.scrolls.insert(dir, at);
}

/// Puts back the shown folder's scroll offset (the top for a new one).
fn restore_scroll(app: &mut Tern) {
	let p = &app.tree.phone;
	let at = p.scrolls.get(&p.dir).copied().unwrap_or_default();
	let body = p.dom.body;
	app.tree.phone.built = None;
	app.ui.set_scroll(body, 0.0, at);
}

/// `rel`'s parent (empty at the root's children).
fn parent(rel: &[u8]) -> &[u8] {
	rel.iter()
		.rposition(|&c| c == b'/')
		.map_or(&rel[..0], |i| &rel[..i])
}

/// `rel`'s parts.
fn parts(rel: &[u8]) -> Vec<&str> {
	std::str::from_utf8(rel)
		.unwrap_or_default()
		.split('/')
		.filter(|s| !s.is_empty())
		.collect()
}

/// `rel` as a relative path.
fn path_of(rel: &[u8]) -> PathBuf {
	PathBuf::from(String::from_utf8_lossy(rel).into_owned())
}

/// `rel`'s last part, or the root's name.
fn leaf(app: &Tern, rel: &[u8]) -> String {
	parts(rel)
		.last()
		.map_or_else(|| root_name(app), |s| (*s).to_owned())
}

/// The root's folder name.
fn root_name(app: &Tern) -> String {
	app.session
		.files
		.root()
		.and_then(|r| r.key.path.file_name())
		.map_or_else(
			|| stencil_i18n::tr!("files_carly.files_phone_mod.files").into_owned(),
			|n| n.to_string_lossy().into_owned(),
		)
}

/// The title: the folder's name, Branches, a remote, or the selection's
/// count.
fn title(app: &Tern) -> String {
	let p = &app.tree.phone;
	if let Some(picked) = &p.picked {
		return match picked.len() {
			0 => stencil_i18n::tr!("files_carly.files_phone_mod.select_items").into_owned(),
			n => stencil_i18n::tr!("files_carly.files_phone_mod.n_selected", n = n),
		};
	}
	match &p.over {
		Over::Branches(None) => {
			stencil_i18n::tr!("files_carly.files_phone_mod.branches").into_owned()
		},
		Over::Branches(Some(remote)) => remote.clone(),
		Over::Folder => leaf(app, &p.dir),
	}
}

/// The shown root's absolute path of `rel`.
fn abs(app: &Tern, rel: &[u8]) -> Option<(hosts::HostId, PathBuf)> {
	let root = app.session.files.root()?;
	Some((root.key.host, root.abs(rel)))
}

/// The repository the page follows ([`crate::view::git::focused_root`]),
/// opened (its root and session) once read.
fn repo(app: &mut Tern) -> Option<Place> {
	let dir = crate::view::git::focused_root(app)?;
	match app.session.repos.open(&dir) {
		Opening::Open(root) => Some(root),
		Opening::Finding | Opening::Failed(_) => None,
	}
}

/// The repository's root as a prefix of root-relative paths: what a
/// root-relative path needs in front to be repository-relative (`None` when
/// the files root isn't inside it).
fn repo_prefix(app: &Tern, repo: &Place) -> Option<String> {
	let root = app.session.files.root()?;
	if root.key.host != repo.host {
		return None;
	}
	let inner = root.key.path.strip_prefix(&repo.root).ok()?;
	let mut s = inner.to_string_lossy().replace('\\', "/");
	if !s.is_empty() {
		s.push('/');
	}
	Some(s)
}

/// Brings the page up to date (from [`super::sync`] on the phone).
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("files_phone_sync").entered();
	if !app.tree.phone.dom.mounted() {
		if !app.tree.phone.open {
			return;
		}
		mount(app);
	}
	if app.tree.phone.open
		&& (!phone::on(app) || app.session.focus_id() != Some(app.tree.phone.pane))
	{
		// Another pane took the screen (the drawer, a file opened) or the
		// window grew out of the phone: the page goes with the pane it
		// covered.
		shut(app);
		return;
	}
	let open = app.tree.phone.open;
	let html = app.ui.root();
	app.ui.toggle_class(html, "fb-on", open);
	let root = app.tree.phone.dom.root;
	app.ui.set_attr(root, "hidden", !open);
	if !open {
		gesture::reset(app);
		return;
	}
	filetree::set_shown(&mut app.session, true);
	filetree::follow(&mut app.session);
	land(app);
	walk(app);
	let repo = repo(app);
	rows::sync(app, repo.as_ref());
	sync_chrome(app, repo.as_ref());
	match (&app.tree.phone.over, app.tree.phone.scope, app.tree.phone.search.is_some()) {
		(_, _, true) => search::sync(app),
		(Over::Branches(_), ..) => branches::sync(app, repo.as_ref()),
		(Over::Folder, Scope::Changed, _) => changed::sync(app, repo.as_ref()),
		_ => {},
	}
	acts::sync(app);
}

/// Settles where the page opens once the root it lies under is known, and
/// follows a new root (the pane went elsewhere).
fn land(app: &mut Tern) {
	let Some(key) = app.session.files.root().map(|r| r.key.clone()) else {
		return;
	};
	let p = &mut app.tree.phone;
	let moved = p.key.as_ref() != Some(&key);
	if !moved && p.want.is_none() {
		return;
	}
	let want = p.want.take();
	p.key = Some(key.clone());
	let Some((host, path)) = want else {
		// Another root: its top.
		p.dir.clear();
		p.scrolls.clear();
		p.built = None;
		return;
	};
	let Some(rel) = (host == key.host)
		.then(|| rel_of(&key.path, &path))
		.flatten()
	else {
		// Not under this root (yet: it may still be resolving).
		if moved {
			p.want = Some((host, path));
		}
		return;
	};
	p.dir = rel;
	p.built = None;
	// A file: its folder, the row marked, once listed ([`walk`]).
	p.mark = None;
	walk(app);
}

/// Lists the folders down to the shown one as their parents list; a file
/// in their place shows its folder with its row marked, a name that isn't
/// there its nearest folder.
fn walk(app: &mut Tern) {
	let p = &app.tree.phone;
	let dir = p.dir.clone();
	let Some(root) = app.session.files.root() else {
		return;
	};
	let tree = &root.tree;
	let (node, exact) = tree.nearest(&dir);
	if node == NodeIx::NONE {
		return;
	}
	let load = tree.load(node);
	let is_dir = tree.kind(node).is_dir();
	if exact && !is_dir {
		// A file: its folder, its row marked.
		let up = parent(&dir).to_vec();
		let p = &mut app.tree.phone;
		p.mark = Some(dir);
		p.dir = up;
		p.built = None;
		return;
	}
	match load {
		Load::Unloaded => app.session.files.list(node, Prio::Reveal),
		Load::Loaded if !exact => {
			// The folder isn't there: its nearest folder.
			let rel = tree.rel(node);
			app.tree.phone.dir = rel;
			app.tree.phone.built = None;
		},
		_ => {},
	}
}

/// Asks for the listings of the page's folders ahead of a tap.
fn prefetch(app: &mut Tern) {
	let nodes: Vec<NodeIx> = {
		let Some(root) = app.session.files.root() else {
			return;
		};
		app.tree
			.phone
			.list
			.iter()
			.filter(|e| e.dir && !e.ignored && root.tree.is_live(e.node))
			.filter(|e| root.tree.load(e.node) == Load::Unloaded)
			.take(PREFETCH)
			.map(|e| e.node)
			.collect()
	};
	for node in nodes {
		app.session.files.list(node, Prio::Prefetch);
	}
}

impl Dom {
	/// Whether the page was mounted.
	fn mounted(&self) -> bool {
		self.root != NodeId::default()
	}
}

/// Mounts the page into `#panel` (hidden until it shows).
fn mount(app: &mut Tern) {
	let panel = app.regions.panel;
	let ui = &mut app.ui;
	let r = ui!(ui, panel =>
		<section id="tn-files" class="fb" aria-label={stencil_i18n::tr!("files_carly.files_phone_mod.files")} hidden on:keydown={key}>
			<header class="fb-nav">
				<span class="fb-lead">
					<button ref=back class="fb-back tp-press tp-btn" type="button"
						on:click={|app: &mut Tern, _| {
							crate::view::phone_nav::back(app);
						}}
						on:pointerdown={crate::view::phone_nav::back_press}>
						<i:back/><span ref=to class="fb-to"/>
					</button>
					<button ref=all class="fb-tb tp-press tp-btn" type="button" hidden
						on:click={|app: &mut Tern, _| acts::select_all(app)}>{stencil_i18n::tr!("files_carly.files_phone_mod.select_all")}</button>
				</span>
				<button ref=title class="fb-title tp-press tp-btn" type="button" aria-haspopup="menu"
					on:click={|app: &mut Tern, ev| acts::title_menu(app, ev.current)}>
					<span ref=name class="fb-tt"/><span ref=chev class="fb-tc" aria-hidden="true"><i:chev/></span>
				</button>
				<span class="fb-trail">
					<button ref=more class="fb-ib tp-press tp-btn" type="button" aria-label={stencil_i18n::tr!("files_carly.files_phone_mod.folder_actions")}
						title={stencil_i18n::tr!("files_carly.files_phone_mod.folder_actions")} aria-haspopup="menu"
						on:click={|app: &mut Tern, ev| acts::folder_menu(app, ev.current)}><i:more/></button>
					<button ref=done class="fb-tb pri tp-press tp-btn" type="button" hidden
						on:click={|app: &mut Tern, _| acts::done(app)}>{stencil_i18n::tr!("files_carly.files_phone_mod.done")}</button>
				</span>
			</header>
			<div ref=loc class="fb-loc"/>
			<div ref=strip class="fb-strip" hidden>
				<button ref=branch class="fb-bpill tp-press tp-btn" type="button"
					on:click={|app: &mut Tern, _| push_over(app, Over::Branches(None))}>
					<i:branch/><span ref=br class="fb-br"/><span ref=ab class="fb-ab"/>
					<span class="fb-bc" aria-hidden="true"><i:chev-r/></span>
				</button>
			</div>
			<div ref=chips class="fb-chips" role="radiogroup" aria-label={stencil_i18n::tr!("files_carly.files_phone_mod.search_in")} hidden/>
			<div ref=body class="fb-body"/>
			<div ref=bar class="fb-bar"/>
		</section>
	);
	let seg = Segmented::default()
		.option("all", stencil_i18n::tr!("files_carly.files_phone_mod.all"))
		.option("changed", stencil_i18n::tr!("files_carly.files_phone_mod.changed"))
		.value("all")
		.on_change(|app: &mut Tern, value: &str| {
			let scope = if value == "changed" {
				Scope::Changed
			} else {
				Scope::All
			};
			set_scope(app, scope);
		})
		.mount(ui, r.strip);
	ui.add_class(seg.root, "mode-seg");
	ui.add_class(seg.root, "fb-seg");
	let items = vrows::container(ui, r.body, 0, ROW);
	ui.add_class(items, "fb-rows");
	ui.set_attr(items, "role", "list");
	ui.set_attr(items, "aria-label", stencil_i18n::tr!("files_carly.files_phone_mod.files"));
	ui.set_items(items, Items {
		mount:   Box::new(rows::mount),
		unmount: Box::new(|app: &mut Tern, _, node| rows::unmount(app, node)),
	});
	let list = ui!(ui, r.body => <div class="fb-list" hidden/>).root;
	app.tree.phone.dom = Dom {
		root: r.root,
		back: r.back,
		to: r.to,
		all: r.all,
		title: r.title,
		name: r.name,
		chev: r.chev,
		more: r.more,
		done: r.done,
		loc: r.loc,
		strip: r.strip,
		branch: r.branch,
		br: r.br,
		ab: r.ab,
		seg: Some(seg),
		chips: r.chips,
		body: r.body,
		items,
		list,
		bar: r.bar,
	};
	for node in [r.body, r.loc] {
		app.ui
			.on(node, EventKind::AnimationEnd, |app: &mut Tern, ev: &mut Event| {
				if ev.animation.as_deref() == Some("fbPushIn") {
					app.ui.remove_class(ev.target, "fb-in");
				}
			});
	}
	gesture::attach(app);
}

/// The page's keys: Esc leaves search, selection or rename, else goes up.
fn key(app: &mut Tern, ev: &mut Event) {
	if ev.key != Some(Key::Escape) {
		return;
	}
	ev.prevent();
	let p = &app.tree.phone;
	if p.lift.is_some() || p.rename.is_some() {
		acts::dismiss(app);
	} else if p.search.is_some() {
		search::cancel(app);
	} else if p.picked.is_some() {
		acts::done(app);
	} else {
		crate::view::phone_nav::back(app);
	}
	app.render();
}

/// Switches All | Changed.
fn set_scope(app: &mut Tern, scope: Scope) {
	if app.tree.phone.scope == scope {
		return;
	}
	keep_scroll(app);
	gesture::reset(app);
	crate::view::touch::haptic(app, crate::view::touch::Haptic::Selection);
	let p = &mut app.tree.phone;
	p.scope = scope;
	p.listed = None;
	p.picked = None;
	let body = p.dom.body;
	if scope == Scope::All {
		restore_scroll(app);
	} else {
		app.ui.set_scroll(body, 0.0, 0.0);
	}
	app.render();
	let body = app.tree.phone.dom.body;
	let ui = &mut app.ui;
	ui.remove_class(body, "fb-fade");
	ui.flush();
	ui.add_class(body, "fb-fade");
}

/// A cheap fingerprint of what the chrome shows.
fn chrome_key(app: &Tern, repo: Option<&Place>) -> u64 {
	use std::hash::{Hash, Hasher};
	let mut h = stencil_hash::hasher();
	let p = &app.tree.phone;
	p.dir.hash(&mut h);
	p.over.hash(&mut h);
	(p.scope == Scope::Changed).hash(&mut h);
	p.picked.as_ref().map(Vec::len).hash(&mut h);
	p.search.is_some().hash(&mut h);
	p.rename.as_ref().map(|r| r.ok).hash(&mut h);
	tabbar::active_title(app).hash(&mut h);
	if let Some(root) = app.session.files.root() {
		root.key.hash(&mut h);
		root
			.summary
			.as_ref()
			.map(|s| (&s.branch, s.ahead, s.behind))
			.hash(&mut h);
	}
	repo.hash(&mut h);
	if let Some(repo) = repo {
		changed::counts(app, repo).hash(&mut h);
	}
	h.finish()
}

/// Brings the nav bar, location line, git strip and thumb zone to the
/// page's state.
fn sync_chrome(app: &mut Tern, repo: Option<&Place>) {
	let key = chrome_key(app, repo);
	if app.tree.phone.chrome == Some(key) {
		return;
	}
	app.tree.phone.chrome = Some(key);
	let crumbs = phone_crumbs(app, 0);
	let title = title(app);
	let p = &app.tree.phone;
	let d = p.dom;
	let selecting = p.picked.is_some();
	let renaming = p.rename.as_ref().map(|r| r.ok);
	let folder = p.over == Over::Folder;
	let searching = p.search.is_some();
	let scope = p.scope;
	let ui = &mut app.ui;
	// Nav.
	let back = crumbs.last().map_or_default(|c| c.label.clone());
	ui.set_text(d.to, &back);
	ui.set_attr(
		d.back,
		"aria-label",
		stencil_i18n::tr!(
			"files_carly.files_phone_mod.back_to_back",
			back = stencil_i18n::Arg::display(&back)
		),
	);
	ui.set_attr(
		d.back,
		"title",
		stencil_i18n::tr!(
			"files_carly.files_phone_mod.back_to_back_hold_for_every_level",
			back = stencil_i18n::Arg::display(&back)
		),
	);
	ui.set_attr(d.back, "hidden", selecting);
	ui.set_attr(d.all, "hidden", !selecting);
	ui.set_text(d.name, &title);
	ui.set_attr(d.chev, "hidden", !folder || selecting);
	ui.set_attr(
		d.title,
		"aria-label",
		stencil_i18n::tr!(
			"files_carly.files_phone_mod.title_view_options",
			title = stencil_i18n::Arg::display(&title)
		),
	);
	ui.toggle_class(d.title, "static", !folder || selecting);
	ui.set_attr(d.more, "hidden", !folder || selecting || renaming.is_some());
	ui.set_attr(d.done, "hidden", !selecting && renaming.is_none());
	ui.toggle_class(d.done, "off", renaming == Some(false));
	if renaming == Some(false) {
		ui.set_attr(d.done, "aria-disabled", "true");
	} else {
		ui.remove_attr(d.done, "aria-disabled");
	}
	// The git strip, in a checkout's folder.
	let summary = app.session.files.root().and_then(|r| r.summary.clone());
	let in_repo = repo.is_some() || summary.is_some();
	let ui = &mut app.ui;
	ui.set_attr(d.strip, "hidden", !(in_repo && folder) || searching);
	if !searching {
		ui.set_attr(d.chips, "hidden", true);
	}
	if let Some(s) = &summary {
		let name = s.branch.clone().unwrap_or_else(|| {
			s.commit
				.as_deref()
				.map_or_else(|| String::from("HEAD"), |c| c.chars().take(7).collect())
		});
		ui.set_text(d.br, &name);
		let mut ab = String::new();
		if s.ahead > 0 {
			let _ = write!(ab, "↑{}", s.ahead);
		}
		if s.behind > 0 {
			if !ab.is_empty() {
				ab.push(' ');
			}
			let _ = write!(ab, "↓{}", s.behind);
		}
		ui.set_text(d.ab, &ab);
		ui.set_attr(d.ab, "hidden", ab.is_empty());
		ui.set_attr(
			d.branch,
			"aria-label",
			stencil_i18n::tr!(
				"files_carly.files_phone_mod.branch_name_branches",
				name = stencil_i18n::Arg::display(&name)
			),
		);
	}
	let changed = repo.map_or(0, |r| changed::counts(app, r).0);
	if let Some(seg) = app.tree.phone.dom.seg {
		let label = if changed > 0 {
			stencil_i18n::tr!(
				"files_carly.files_phone_mod.changed_changed",
				changed = stencil_i18n::Arg::display(&changed)
			)
		} else {
			stencil_i18n::tr!("files_carly.files_phone_mod.changed").into_owned()
		};
		let ui = &mut app.ui;
		if let Some(&button) = ui.children(seg.root).get(2) {
			ui.set_text(button, &label);
		}
		seg.set_value(
			ui,
			if scope == Scope::Changed {
				"changed"
			} else {
				"all"
			},
		);
	}
	sync_loc(app);
	acts::sync_bar(app, repo);
}

/// The location line: the host chip and path at the root, else crumbs, each
/// popping straight to its level.
fn sync_loc(app: &mut Tern) {
	let p = &app.tree.phone;
	let loc = p.dom.loc;
	let dir = p.dir.clone();
	let over = p.over.clone();
	let Some((host, path)) = app
		.session
		.files
		.root()
		.map(|r| (r.key.host, r.key.path.clone()))
	else {
		app.ui.clear_children(loc);
		return;
	};
	let host_name = app.session.host(host).map(|h| h.name.clone());
	let root = root_name(app);
	let ui = &mut app.ui;
	ui.clear_children(loc);
	ui.toggle_class(loc, "crumbs", !dir.is_empty() || over != Over::Folder);
	if dir.is_empty() && over == Over::Folder {
		if let Some(name) = host_name.filter(|n| !n.is_empty()) {
			ui!(ui, loc => <span class="fb-host">{name}</span>);
		}
		let at = ui!(ui, loc => <span class="fb-path"/>).root;
		crate::view::place::path(ui, at, &tilde(&path));
		return;
	}
	let names: Vec<String> = std::iter::once(root)
		.chain(parts(&dir).into_iter().map(str::to_owned))
		.collect();
	let deep = names.len();
	// A path wider than the line keeps its end: the start fades out.
	let long = names.iter().map(|n| n.chars().count() + 3).sum::<usize>() > 44;
	ui.toggle_class(loc, "long", long);
	let strip = ui!(ui, loc => <span class="fb-crumbs"/>).root;
	for (k, name) in names.into_iter().enumerate() {
		if k > 0 {
			ui!(ui, strip => <span class="fb-sep" aria-hidden="true">"/"</span>);
		}
		if k + 1 == deep && over == Over::Folder {
			ui!(ui, strip => <span class="fb-c cur" aria-current="page">{name}</span>);
			continue;
		}
		let c =
			ui!(ui, strip => <button class="fb-c tp-press" type="button">{name.clone()}</button>).root;
		// Up to folder `k`: the levels between it and here.
		let up = deep - 1 - k + usize::from(over != Over::Folder);
		ui.set_attr(
			c,
			"aria-label",
			stencil_i18n::tr!(
				"files_carly.files_phone_mod.up_to_name",
				name = stencil_i18n::Arg::display(&name)
			),
		);
		ui.on(c, EventKind::Click, move |app: &mut Tern, _| {
			let pane = app.tree.phone.pane;
			crate::view::phone_nav::pop(app, pane, up);
			app.render();
		});
	}
}

/// The page as `state` reports it (scenarios and tests).
pub fn state(app: &Tern) -> serde_json::Value {
	let p = &app.tree.phone;
	serde_json::json!({
		"open": p.open,
		"dir": String::from_utf8_lossy(&p.dir),
		"scope": format!("{:?}", p.scope),
		"over": format!("{:?}", p.over),
		"rows": p.list.iter().map(|e| e.name.clone()).collect::<Vec<_>>(),
		"mark": p.mark.as_ref().map(|m| String::from_utf8_lossy(m).into_owned()),
		"picked": p.picked.as_ref().map(Vec::len),
		"searching": p.search.is_some(),
		"back": phone_crumbs(app, 0).into_iter().map(|c| c.label).collect::<Vec<_>>(),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_folder_goes_up_one_part() {
		assert_eq!(parent(b"crates/tern/src"), b"crates/tern");
		assert_eq!(parent(b"crates"), b"");
		assert_eq!(parent(b""), b"");
		assert_eq!(parts(b"crates/tern"), vec!["crates", "tern"]);
	}
}
