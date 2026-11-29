//! What the page does with files: its menus, the thumb zone, the long
//! press, selecting, moving, creating, renaming and deleting
//! (files-browse-07 to -12).
//!
//! - **The title menu** chooses the tree and how it shows (follow the tab or
//!   the pinned folder, Open Folder…, Hosts…, hidden and ignored files, the
//!   sort, Refresh); **⋯** acts on the folder (New Tab Here, cd Here, Split
//!   Here, Pin as Root, Copy Path, Share…, Select); **+** makes something (New
//!   File, New Folder, Paste).
//! - **The long press** lifts the row: the page dims and blurs under a preview
//!   (a file's head with its changes marked, a folder's first entries) and the
//!   whole menu (`div.fb-lift`), a medium impact as it lifts.
//! - **Select** puts checks on the rows and the count in the title; the thumb
//!   zone becomes Insert · Copy paths · Share · Move · Delete.
//! - **Move…** is a folder picker sheet ([`super::super::super::phone_sheet`]):
//!   folders only, the moving ones dimmed, Move here and New Folder.
//! - **New** is a short sheet over the keyboard: File | Folder, the name, and
//!   where it goes, a path that opens the same picker.
//! - **Rename** happens in the row: the name becomes the field with its stem
//!   selected; a taken name is said under the row and Done dims until it is
//!   free.
//! - **Delete** asks nothing: the row folds away and an Undo toast rises
//!   (`ops::toast` on the phone); a host without a Trash asks first.

use std::path::PathBuf;

use stencil_files::{
	model::Load,
	ops::{Op, validate_name},
};
use stencil_kit::{InlineEdit, InlineSelection, MenuItem, Segmented};
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, EventKind, Key, NodeId, Tag, ui};
use stencil_window::ClipboardData;

use super::{Over, Scope, Sort, gesture::Target, rows};
use crate::{
	filetree::{self, RootKey},
	session::{file::FileRef, hosts},
	view::{
		Tern, file, menus,
		phone_sheet::{self, Detent, Dismiss, Spec},
		touch::{self, Haptic},
	},
};

/// The row being renamed.
pub struct Rename {
	/// Its entry.
	pub rel: Vec<u8>,
	/// Its row.
	pub row: NodeId,
	/// What is typed.
	value:   String,
	/// The name is free.
	pub ok:  bool,
	/// A folder.
	dir:     bool,
}

/// The lift: the long-pressed row's preview and menu.
pub struct Lift {
	/// `div.fb-lift`.
	root:   NodeId,
	/// What it acts on.
	target: Target,
	/// The menu.
	menu:   NodeId,
}

/// The folder picker sheet: what it moves (none: it chooses where a new
/// entry goes) and the folder it shows.
pub struct Picker {
	/// What moves.
	moving: Vec<Vec<u8>>,
	/// The folder shown (root-relative).
	dir:    Vec<u8>,
	/// Its page.
	page:   NodeId,
	/// The tree generation it was filled at.
	stamp:  u64,
}

/// The New sheet's draft.
pub(super) struct Draft {
	/// A folder.
	dir:   bool,
	/// Where (root-relative).
	into:  Vec<u8>,
	/// The name field.
	field: NodeId,
	/// Its message.
	msg:   NodeId,
	/// The destination's label.
	dest:  NodeId,
	/// Create.
	go:    NodeId,
}

// ---------------------------------------------------------------- the menus

/// The title menu: which tree and how to show it.
pub fn title_menu(app: &mut Tern, anchor: NodeId) {
	let p = &app.tree.phone;
	if p.over != Over::Folder || p.picked.is_some() {
		return;
	}
	let s = &app.session.settings.file_tree;
	let (hidden, ignored) = (s.hidden, s.ignored);
	let sort = p.sort;
	let pin = app
		.session
		.tab()
		.and_then(|t| app.session.files.pins.get(&t.id))
		.map(|k| k.path.to_string_lossy().into_owned());
	let local = app
		.session
		.files
		.root()
		.is_some_and(|r| hosts::on_this_machine(r.key.host));
	let mut items = vec![
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.follow_the_tab"))
			.lead(Icon::Eye)
			.checked(pin.is_none())
			.on_click(|app: &mut Tern| {
				filetree::pin(&mut app.session, None);
				app.render();
			}),
	];
	if let Some(pin) = pin {
		items.push(MenuItem::new(pin).lead(Icon::Pin).checked(true));
	}
	if local {
		items.push(
			MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.open_folder"))
				.lead(Icon::FolderGo)
				.on_click(super::super::open_folder),
		);
	}
	items.extend([
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.hosts"))
			.lead(Icon::Server)
			.on_click(|app: &mut Tern| crate::view::commands::Command::SwitchHost.run(app)),
		MenuItem::separator(),
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.show_hidden_files"))
			.lead(Icon::EyeOff)
			.checked(hidden)
			.on_click(|app: &mut Tern| view_toggle(app, |s| s.hidden = !s.hidden)),
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.show_ignored_files"))
			.lead(Icon::FunnelX)
			.checked(ignored)
			.on_click(|app: &mut Tern| view_toggle(app, |s| s.ignored = !s.ignored)),
		MenuItem::separator(),
	]);
	for (label, by) in [
		(stencil_i18n::tr!("files_carly.files_phone_acts.sort_by_name"), Sort::Name),
		(stencil_i18n::tr!("files_carly.files_phone_acts.sort_by_kind"), Sort::Kind),
		(stencil_i18n::tr!("files_carly.files_phone_acts.changes_first"), Sort::Changes),
	] {
		items.push(
			MenuItem::new(label)
				.checked(sort == by)
				.on_click(move |app: &mut Tern| {
					touch::haptic(app, Haptic::Selection);
					app.tree.phone.sort = by;
					app.tree.phone.built = None;
					app.render();
				}),
		);
	}
	items.extend([
		MenuItem::separator(),
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.refresh"))
			.lead(Icon::Refresh)
			.on_click(refresh),
	]);
	menus::toggle_below(app, anchor, items);
}

/// Flips a view setting and saves it (the rows rebuild).
fn view_toggle(app: &mut Tern, flip: impl FnOnce(&mut crate::settings::FileTreeSettings)) {
	touch::haptic(app, Haptic::Selection);
	flip(&mut app.session.settings.file_tree);
	app.session.save_settings();
	app.tree.phone.built = None;
	app.render();
}

/// Lists the folder again and re-reads git status.
fn refresh(app: &mut Tern) {
	if let Some(node) = folder_node(app) {
		app.session
			.files
			.list(node, stencil_files::proto::Prio::Reveal);
	}
	filetree::refresh_status(&app.session);
	app.render();
}

/// The shown folder's node.
fn folder_node(app: &Tern) -> Option<stencil_files::model::NodeIx> {
	let root = app.session.files.root()?;
	let dir = &app.tree.phone.dir;
	if dir.is_empty() {
		Some(root.tree.root())
	} else {
		root.tree.resolve(dir)
	}
}

/// The shown folder's absolute path and host.
fn folder(app: &Tern) -> Option<(hosts::HostId, PathBuf)> {
	super::abs(app, &app.tree.phone.dir)
}

/// ⋯: what to do with this folder.
pub fn folder_menu(app: &mut Tern, anchor: NodeId) {
	let Some((host, dir)) = folder(app) else {
		return;
	};
	let shell = terminal(app).is_some();
	let d1 = dir.clone();
	let d2 = dir.clone();
	let d3 = dir.clone();
	let d4 = dir.clone();
	let d5 = dir.clone();
	let items = vec![
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.new_tab_here"))
			.lead(Icon::Plus)
			.on_click(move |app: &mut Tern| {
				super::close(app);
				app.session.new_tab_in(d1.clone());
				app.render();
			}),
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.cd_here"))
			.lead(Icon::Terminal)
			.disabled(!shell)
			.on_click(move |app: &mut Tern| cd(app, &d2)),
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.split_here"))
			.lead(Icon::Split)
			.on_click(move |app: &mut Tern| {
				super::close(app);
				app.session.split_in(crate::layout::Axis::Row, d3.clone());
				app.render();
			}),
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.pin_as_root"))
			.lead(Icon::Pin)
			.on_click(move |app: &mut Tern| {
				filetree::pin(&mut app.session, Some(RootKey { host, path: d4.clone() }));
				app.tree.phone.want = Some((host, d4.clone()));
				app.render();
			}),
		MenuItem::separator(),
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.copy_path"))
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| {
				copy_text(
					app,
					&d5.to_string_lossy(),
					&stencil_i18n::tr!("files_carly.files_phone_acts.copied_path"),
				)
			}),
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.share"))
			.lead(Icon::Share)
			.on_click(move |app: &mut Tern| {
				share(app, std::slice::from_ref(&dir), host);
			}),
		MenuItem::separator(),
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.select"))
			.lead(Icon::Check)
			.on_click(|app: &mut Tern| select(app, None)),
	];
	menus::toggle_below(app, anchor, items);
}

/// +: New File · New Folder · Paste.
fn plus_menu(app: &mut Tern, anchor: NodeId) {
	let host = app.session.files.root().map(|r| r.key.host);
	let paste = super::super::ops::has_copied(app, host);
	let mut items = vec![
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.new_file"))
			.lead(Icon::FilePlus)
			.on_click(|app: &mut Tern| new_sheet(app, false)),
		MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.new_folder"))
			.lead(Icon::FolderPlus)
			.on_click(|app: &mut Tern| new_sheet(app, true)),
	];
	if paste {
		items.push(MenuItem::separator());
		items.push(
			MenuItem::new(stencil_i18n::tr!("files_carly.files_phone_acts.paste"))
				.lead(Icon::Clipboard)
				.on_click(|app: &mut Tern| {
					if let Some((_, into)) = folder(app) {
						super::super::ops::paste_copied(app, into);
					}
				}),
		);
	}
	menus::toggle_below(app, anchor, items);
}

// ------------------------------------------------------------ the thumb zone

/// One select-bar action: its label, icon, and what it does.
type BarAct = (std::borrow::Cow<'static, str>, Icon, fn(&mut Tern));

/// Fills the thumb zone for the page's mode: the search pill and +, the
/// Changed scope's commit pill, the select bar, the refs filter; nothing
/// while renaming.
pub fn sync_bar(app: &mut Tern, repo: Option<&stencil_git::repos::Place>) {
	let p = &app.tree.phone;
	let bar = p.dom.bar;
	if p.search.is_some() {
		super::search::bar(app);
		return;
	}
	let picked = p.picked.as_ref().map(Vec::len);
	let renaming = p.rename.is_some();
	let over = p.over.clone();
	let scope = p.scope;
	let here = super::leaf(app, &app.tree.phone.dir);
	let staged = repo.map_or(0, |r| super::changed::counts(app, r).1);
	let ui = &mut app.ui;
	ui.clear_children(bar);
	ui.set_attr(bar, "hidden", renaming);
	for class in ["sel", "refs", "find"] {
		ui.remove_class(bar, class);
	}
	if let Some(n) = picked {
		ui.add_class(bar, "sel");
		let acts: [BarAct; 5] = [
			(stencil_i18n::tr!("files_carly.files_phone_acts.insert"), Icon::PathInsert, |app| {
				let rels = picked_rels(app);
				insert(app, &rels, true);
			}),
			(stencil_i18n::tr!("files_carly.files_phone_acts.copy_paths"), Icon::Copy, |app| {
				let paths = picked_paths(app);
				let text = paths
					.iter()
					.map(|p| p.to_string_lossy())
					.collect::<Vec<_>>()
					.join("\n");
				copy_text(app, &text, &stencil_i18n::tr!("files_carly.files_phone_acts.copied_paths"));
			}),
			(stencil_i18n::tr!("files_carly.files_phone_acts.share_2"), Icon::Share, |app| {
				let paths = picked_paths(app);
				if let Some(host) = app.session.files.root().map(|r| r.key.host) {
					share(app, &paths, host);
				}
			}),
			(stencil_i18n::tr!("files_carly.files_phone_acts.move_2"), Icon::FolderGo, |app| {
				let rels = picked_rels(app);
				move_picker(app, rels);
			}),
			(stencil_i18n::tr!("files_carly.files_phone_acts.delete"), Icon::Trash, |app| {
				let rels = picked_rels(app);
				app.tree.phone.picked = None;
				trash(app, rels, None);
			}),
		];
		let host =
			ui!(ui, bar => <div class="fb-selbar" role="toolbar" aria-label={stencil_i18n::tr!("files_carly.files_phone_acts.selection")}/>).root;
		let acts_count = acts.len();
		for (index, (label, icon, f)) in acts.into_iter().enumerate() {
			let b = ui!(ui, host =>
				<button class="fb-sa tp-press tp-btn" type="button"
					on:click={move |app: &mut Tern, _| f(app)}><span class="fb-sa-l">{label}</span></button>
			)
			.root;
			if index == acts_count - 1 {
				ui.add_class(b, "bad");
			}
			let i = ui!(ui, b => <span class="fb-sa-i" aria-hidden="true"/>).root;
			Component::<Tern>::mount(icon, ui, i);
			let first = ui.children(b).first().copied();
			ui.insert_before(b, i, first);
			if n == 0 {
				ui.set_attr(b, "disabled", true);
			}
		}
		return;
	}
	if matches!(over, Over::Branches(_)) {
		ui.add_class(bar, "refs");
		super::branches::bar(app);
		return;
	}
	let ui = &mut app.ui;
	let pill = ui!(ui, bar =>
		<button class="fb-spill tp-press" type="button"
			on:click={|app: &mut Tern, _| super::search::start(app)}>
			<i:search/><span class="fb-sq">{stencil_i18n::tr!("files_carly.files_phone_acts.search_here", here = stencil_i18n::Arg::display(&here))}</span>
		</button>
	)
	.root;
	ui.set_attr(
		pill,
		"aria-label",
		stencil_i18n::tr!(
			"files_carly.files_phone_acts.search_here",
			here = stencil_i18n::Arg::display(&here)
		),
	);
	if scope == Scope::Changed {
		let label = if staged > 0 {
			format!("Commit {}…", rows::count(staged, "file", "files"))
		} else {
			stencil_i18n::tr!("files_carly.files_phone_acts.stage_to_commit").into_owned()
		};
		let b = ui!(ui, bar =>
			<button class="fb-fab pri tp-press tp-btn" type="button"
				on:click={|app: &mut Tern, _| super::changed::commit(app)}>{label}</button>
		)
		.root;
		if staged == 0 {
			ui.add_class(b, "off");
			ui.set_attr(b, "aria-disabled", "true");
		}
	} else {
		ui!(ui, bar =>
			<button class="fb-fab tp-press tp-btn" type="button" aria-label={stencil_i18n::tr!("files_carly.files_phone_acts.new")} title={stencil_i18n::tr!("files_carly.files_phone_acts.new_file_folder_or_paste")}
				aria-haspopup="menu" on:click={|app: &mut Tern, ev| plus_menu(app, ev.current)}><i:plus/></button>
		);
	}
}

// ---------------------------------------------------------------- selecting

/// Enters select mode (`first` picked); a light impact.
pub fn select(app: &mut Tern, first: Option<Vec<u8>>) {
	dismiss(app);
	super::gesture::close_open(app);
	app.tree.phone.picked = Some(first.into_iter().collect());
	app.tree.phone.built = None;
	touch::haptic(app, Haptic::Light);
	app.render();
}

/// Picks or unpicks `rel` (a selection tick).
pub fn toggle_pick(app: &mut Tern, rel: Vec<u8>) {
	let Some(picked) = app.tree.phone.picked.as_mut() else {
		return;
	};
	match picked.iter().position(|r| *r == rel) {
		Some(i) => {
			picked.remove(i);
		},
		None => picked.push(rel),
	}
	app.tree.phone.built = None;
	touch::haptic(app, Haptic::Selection);
	app.render();
}

/// Select All: every entry of the folder (all again: none).
pub fn select_all(app: &mut Tern) {
	let all: Vec<Vec<u8>> = app.tree.phone.list.iter().map(|e| e.rel.clone()).collect();
	if let Some(picked) = app.tree.phone.picked.as_mut() {
		*picked = if picked.len() == all.len() {
			Vec::new()
		} else {
			all
		};
	}
	app.tree.phone.built = None;
	touch::haptic(app, Haptic::Selection);
	app.render();
}

/// Done: commits a rename, or leaves select mode.
pub fn done(app: &mut Tern) {
	if app.tree.phone.rename.is_some() {
		commit_rename(app);
		return;
	}
	app.tree.phone.picked = None;
	app.tree.phone.built = None;
	app.render();
}

/// The picked entries.
fn picked_rels(app: &Tern) -> Vec<Vec<u8>> {
	app.tree.phone.picked.clone().unwrap_or_default()
}

/// The picked entries' absolute paths.
fn picked_paths(app: &Tern) -> Vec<PathBuf> {
	picked_rels(app)
		.iter()
		.filter_map(|r| super::abs(app, r).map(|(_, p)| p))
		.collect()
}

// --------------------------------------------------------------- operations

/// Opens file `rel` (files-open's page, the folder its Back).
pub fn open_file(app: &mut Tern, rel: &[u8]) {
	let Some((host, path)) = super::abs(app, rel) else {
		return;
	};
	let (label, restore) = super::back_to(app);
	let back = file::phone::Return { label, restore: Some(restore) };
	file::phone::open_page(
		app,
		FileRef { host, path },
		None,
		crate::plugins::Origin::Files,
		Some(back),
	);
	app.render();
}

/// The covered pane when it is a terminal block.
fn terminal(app: &Tern) -> Option<u64> {
	app.session
		.pane(app.tree.phone.pane)
		.filter(|p| p.term.is_some() && p.file().is_none())
		.map(|p| p.id)
}

/// Types `rels`' paths at the covered pane's prompt (relative to its
/// directory) and goes back to it; `button`: a success tick (a full swipe
/// had its impact).
pub fn insert(app: &mut Tern, rels: &[Vec<u8>], button: bool) {
	let pane = app.tree.phone.pane;
	let paths: Vec<PathBuf> = rels
		.iter()
		.filter_map(|r| super::abs(app, r).map(|(_, p)| p))
		.collect();
	let Some(cwd) = app.session.pane(pane).map(|p| p.dir.path.clone()) else {
		return;
	};
	if paths.is_empty() {
		return;
	}
	let mut text = crate::browse::insert_text(&cwd, &paths);
	text.push(' ');
	super::close(app);
	app.paste_into(pane, &text, Vec::new());
	if button {
		touch::haptic(app, Haptic::Success);
	}
	app.render();
}

/// `cd` into `dir` at the covered terminal's prompt, and back to it.
fn cd(app: &mut Tern, dir: &std::path::Path) {
	let Some(id) = terminal(app) else {
		return;
	};
	let Some(pane) = app.session.pane(id) else {
		return;
	};
	if pane.commands.running.is_some() || !pane.at_prompt() {
		stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Info,
			&stencil_i18n::tr!(
				"files_carly.files_phone_acts.busy_swipe_a_row_right_to_insert_its_path_instead"
			),
			"",
		);
		return;
	}
	let line = format!("cd {}\r", crate::browse::insert_text(&pane.dir.path, &[dir.to_path_buf()]));
	if let Some(term) = app.session.pane_mut(id).and_then(|p| p.term.as_mut()) {
		term.write(line.as_bytes());
	}
	super::close(app);
	touch::haptic(app, Haptic::Success);
}

/// Puts `text` on the pasteboard, saying `what` with a success tick.
fn copy_text(app: &mut Tern, text: &str, what: &str) {
	app.system
		.set_clipboard(ClipboardData { text: Some(text.to_owned()), ..ClipboardData::default() });
	touch::haptic(app, Haptic::Success);
	let first = text.lines().next().unwrap_or_default();
	stencil_kit::toast(&mut app.ui, what, first);
}

/// The system share sheet for `paths` (files on this machine; a remote
/// host's as their paths).
fn share(app: &mut Tern, paths: &[PathBuf], host: hosts::HostId) {
	let anchor = app.ui.rect(app.tree.phone.dom.bar);
	let mut data = stencil_window::ShareData::default();
	if hosts::on_this_machine(host) {
		data.files = paths.to_vec();
	} else {
		data.text = Some(
			paths
				.iter()
				.map(|p| p.to_string_lossy())
				.collect::<Vec<_>>()
				.join("\n"),
		);
	}
	app.system.share(data, anchor);
}

/// Moves `rels` to the Trash: their rows fold away first; the toast offers
/// Undo ([`super::super::ops::toast`]).
pub fn trash(app: &mut Tern, rels: Vec<Vec<u8>>, row: Option<NodeId>) {
	let Some(host) = app.session.files.root().map(|r| r.key.host) else {
		return;
	};
	let paths: Vec<PathBuf> = rels
		.iter()
		.filter_map(|r| super::abs(app, r).map(|(_, p)| p))
		.collect();
	if paths.is_empty() {
		return;
	}
	let rows: Vec<NodeId> = match row {
		Some(r) => vec![r],
		None => app
			.tree
			.phone
			.slots
			.iter()
			.filter(|(_, i)| {
				app.tree
					.phone
					.list
					.get(**i)
					.is_some_and(|e| rels.contains(&e.rel))
			})
			.map(|(&n, _)| n)
			.collect(),
	};
	for &r in &rows {
		app.ui.add_class(r, "fb-fold");
	}
	app.ui.after(250.0, move |app: &mut Tern| {
		super::super::ops::trash_paths(app, host, paths);
		for r in rows {
			if app.ui.contains(r) {
				app.ui.remove_class(r, "fb-fold");
			}
		}
		app.render();
	});
	app.tree.phone.built = None;
	app.render();
}

/// Duplicates `rel` beside itself.
fn duplicate(app: &mut Tern, rel: &[u8]) {
	if let Some((_, path)) = super::abs(app, rel) {
		super::super::ops::duplicate_paths(app, vec![path]);
	}
}

// ------------------------------------------------------------------ rename

/// Starts renaming `rel` in its row.
fn rename(app: &mut Tern, rel: Vec<u8>) {
	let dir = app.tree.phone.list.iter().any(|e| e.rel == rel && e.dir);
	let value = super::leaf(app, &rel);
	app.tree.phone.rename = Some(Rename { rel, row: NodeId::default(), value, ok: true, dir });
	app.tree.phone.built = None;
	if let Some(i) = app
		.tree
		.phone
		.list
		.iter()
		.position(|e| Some(&e.rel) == app.tree.phone.rename.as_ref().map(|r| &r.rel))
	{
		let items = app.tree.phone.dom.items;
		app.ui
			.reveal_item(items, i, stencil_ui::ScrollBlock::Nearest);
	}
	app.render();
}

/// Mounts the rename field into row `row` (its fill), keeping what was
/// typed.
pub fn mount_rename(app: &mut Tern, row: NodeId) {
	let Some(r) = app.tree.phone.rename.as_mut() else {
		return;
	};
	r.row = row;
	let (value, dir, ok) = (r.value.clone(), r.dir, r.ok);
	let Some(tx) = app.ui.query_all(".fb-tx").ok().and_then(|all| {
		all.into_iter()
			.find(|&n| app.ui.ancestors(n).any(|a| a == row))
	}) else {
		return;
	};
	let ui = &mut app.ui;
	ui.clear_children(tx);
	let input = InlineEdit::<Tern>::default()
		.value(value.clone())
		.label(stencil_i18n::tr!(
			"files_carly.files_phone_acts.rename_value",
			value = stencil_i18n::Arg::display(&value)
		))
		.class("fb-rn")
		.selection(if dir {
			InlineSelection::All
		} else {
			InlineSelection::Stem
		})
		.on_input(|app: &mut Tern, value: &str| check_rename(app, value))
		.on_commit(|app: &mut Tern, _| {
			// Blur commits only a free name; ⏎ keeps a taken one open.
			let focused = app.tree.phone.rename.as_ref().is_some_and(|r| {
				app.ui
					.focused()
					.is_some_and(|f| app.ui.ancestors(f).any(|a| a == r.row))
			});
			if focused || app.tree.phone.rename.as_ref().is_some_and(|r| r.ok) {
				commit_rename(app);
			} else {
				end_rename(app);
				app.render();
			}
		})
		.on_cancel(|app: &mut Tern| {
			end_rename(app);
			app.render();
		})
		.mount(ui, tx)
		.input;
	ui.toggle_class(input, "bad", !ok);
	let msg = ui!(ui, row => <div class="fb-rn-msg" role="alert" hidden/>).root;
	if !ok {
		say_taken(ui, msg, &value);
	}
}

/// Says that `name` is taken, in `msg`.
fn say_taken(ui: &mut stencil_ui::Ui<Tern>, msg: NodeId, name: &str) {
	ui.clear_children(msg);
	ui.append_text(msg, &stencil_i18n::tr!("files_carly.files_phone_acts.there_s_already_a"));
	ui!(ui, msg => <code>{name.to_owned()}</code>);
	ui.append_text(msg, &stencil_i18n::tr!("files_carly.files_phone_acts.here"));
	ui.remove_attr(msg, "hidden");
}

/// Why `name` can't be the renamed entry's: `None` when it can.
fn rename_problem(app: &Tern, name: &str) -> Option<String> {
	let r = app.tree.phone.rename.as_ref()?;
	if let Err(e) = validate_name(name) {
		return Some(e.to_string());
	}
	let old = super::leaf(app, &r.rel);
	if old.eq_ignore_ascii_case(name) {
		return None;
	}
	taken(app, &app.tree.phone.dir, name).then(|| String::from("taken"))
}

/// Whether folder `dir` (root-relative) has an entry named `name`.
fn taken(app: &Tern, dir: &[u8], name: &str) -> bool {
	let Some(root) = app.session.files.root() else {
		return false;
	};
	let tree = &root.tree;
	let node = if dir.is_empty() {
		Some(tree.root())
	} else {
		tree.resolve(dir)
	};
	node.is_some_and(|n| {
		tree.child(n, name.as_bytes(), true).is_some()
			|| tree.child(n, name.as_bytes(), false).is_some()
	})
}

/// The field changed: says a taken name under the row (an error tick as it
/// becomes taken) and dims Done.
fn check_rename(app: &mut Tern, value: &str) {
	let problem = rename_problem(app, value);
	let Some(r) = app.tree.phone.rename.as_mut() else {
		return;
	};
	value.clone_into(&mut r.value);
	let was = r.ok;
	r.ok = problem.is_none();
	let (row, ok) = (r.row, r.ok);
	if was && !ok {
		touch::haptic(app, Haptic::Error);
	}
	let ui = &mut app.ui;
	let parts: Vec<NodeId> = ui.children(row).to_vec();
	for n in parts {
		if ui.has_class(n, "fb-rn-msg") {
			match &problem {
				Some(p) if p == "taken" => say_taken(ui, n, value),
				Some(p) => {
					ui.clear_children(n);
					ui.append_text(n, p);
					ui.remove_attr(n, "hidden");
				},
				None => ui.set_attr(n, "hidden", true),
			}
		}
	}
	if let Some(input) = ui.query_all(".fb-rn").ok().and_then(|v| v.first().copied()) {
		ui.toggle_class(input, "bad", !ok);
	}
	app.tree.phone.chrome = None;
	app.render();
}

/// Renames the entry as typed (a free name), leaving the field.
fn commit_rename(app: &mut Tern) {
	let Some(r) = app.tree.phone.rename.as_ref() else {
		return;
	};
	if !r.ok {
		touch::haptic(app, Haptic::Error);
		return;
	}
	let (rel, name) = (r.rel.clone(), r.value.clone());
	let old = super::leaf(app, &rel);
	end_rename(app);
	if old == name {
		return;
	}
	let Some((_, from)) = super::abs(app, &rel) else {
		return;
	};
	let to = from.with_file_name(&name);
	app.tree.phone.flash = Some(rows::join(super::parent(&rel), name.as_bytes()));
	filetree::run_op(
		&mut app.session,
		Op::Rename { from, to },
		stencil_i18n::tr!(
			"files_carly.files_phone_acts.rename_old",
			old = stencil_i18n::Arg::display(&old)
		),
		false,
		false,
	);
	app.render();
}

/// Leaves the rename field (the caller renders).
fn end_rename(app: &mut Tern) {
	if app.tree.phone.rename.take().is_some() {
		app.tree.phone.built = None;
		app.tree.phone.chrome = None;
		app.ui.blur();
	}
}

// --------------------------------------------------------------------- lift

/// Lifts row `row` into its preview and menu (a medium impact).
pub fn lift(app: &mut Tern, row: NodeId, target: Target) {
	dismiss(app);
	menus::close(app);
	let items = lift_items(app, &target);
	if items.is_empty() {
		return;
	}
	let body = app.ui.body();
	let ui = &mut app.ui;
	let r = ui!(ui, body =>
		<div class="fb-lift" role="dialog" aria-modal="true" aria-label={stencil_i18n::tr!("files_carly.files_phone_acts.actions")}>
			<div class="fb-lift-scrim" on:click={|app: &mut Tern, _| dismiss(app)}/>
			<div ref=pv class="fb-lift-pv"/>
			<div ref=menu class="fb-menu" role="menu"/>
		</div>
	);
	app.tree.phone.lift = Some(Lift { root: r.root, target: target.clone(), menu: r.menu });
	fill_menu(app, items);
	preview(app, row, &target, r.pv);
	touch::haptic(app, Haptic::Medium);
	stencil_kit::focus::contain(&mut app.ui, r.root);
	if let Some(&first) = app.ui.children(r.menu).first() {
		app.ui.focus(first);
	}
}

/// One menu row: its label, icon, tone and what it runs.
struct Item {
	/// Label.
	label: String,
	/// Icon.
	icon:  Icon,
	/// Destructive.
	bad:   bool,
	/// A group starts here.
	gap:   bool,
	/// What it runs (after the lift folds away).
	run:   std::rc::Rc<dyn Fn(&mut Tern)>,
}

/// An item running `f`.
fn item(label: &str, icon: Icon, f: impl Fn(&mut Tern) + 'static) -> Item {
	Item { label: label.to_owned(), icon, bad: false, gap: false, run: std::rc::Rc::new(f) }
}

impl Item {
	/// Destructive.
	const fn bad(mut self) -> Self {
		self.bad = true;
		self
	}

	/// Starts a group.
	const fn gap(mut self) -> Self {
		self.gap = true;
		self
	}
}

/// The menu for `target`, grouped: open, hand off, edit, destroy.
fn lift_items(app: &Tern, target: &Target) -> Vec<Item> {
	match target {
		Target::Entry { rel, dir } => {
			let (r1, r2, r3, r4, r5, r6, r7, r8, r9) = (
				rel.clone(),
				rel.clone(),
				rel.clone(),
				rel.clone(),
				rel.clone(),
				rel.clone(),
				rel.clone(),
				rel.clone(),
				rel.clone(),
			);
			let dir = *dir;
			let host = app.session.files.root().map_or_default(|r| r.key.host);
			let mut v =
				vec![item("Open", if dir { Icon::FolderOpen } else { Icon::Open }, move |app| {
					super::gesture::activate(app, &Target::Entry { rel: r1.clone(), dir });
				})];
			v.push(if dir {
				item(
					&stencil_i18n::tr!("files_carly.files_phone_acts.new_tab_here"),
					Icon::Plus,
					move |app| {
						if let Some((_, p)) = super::abs(app, &r2) {
							super::close(app);
							app.session.new_tab_in(p);
							app.render();
						}
					},
				)
			} else {
				item(
					&stencil_i18n::tr!("files_carly.files_phone_acts.open_in_new_tab"),
					Icon::Plus,
					move |app| {
						if let Some((host, path)) = super::abs(app, &r2) {
							super::close(app);
							file::open_from(
								app,
								file::Open::new(FileRef { host, path }, file::Where::Tab),
								crate::plugins::Origin::Files,
							);
							app.render();
						}
					},
				)
			});
			v.push(
				item(
					&stencil_i18n::tr!("files_carly.files_phone_acts.insert_path_at_prompt"),
					Icon::PathInsert,
					move |app| {
						insert(app, std::slice::from_ref(&r3), true);
					},
				)
				.gap(),
			);
			v.push(item(
				&stencil_i18n::tr!("files_carly.files_phone_acts.copy_path"),
				Icon::Copy,
				move |app| copy_menu(app, &r4),
			));
			v.push(item(
				&stencil_i18n::tr!("files_carly.files_phone_acts.share"),
				Icon::Share,
				move |app| {
					if let Some((_, p)) = super::abs(app, &r5) {
						share(app, &[p], host);
					}
				},
			));
			v.push(
				item(
					&stencil_i18n::tr!("files_carly.files_phone_acts.rename"),
					Icon::Pen,
					move |app| rename(app, r6.clone()),
				)
				.gap(),
			);
			v.push(item(
				&stencil_i18n::tr!("files_carly.files_phone_acts.duplicate"),
				Icon::Copy,
				move |app| duplicate(app, &r7),
			));
			v.push(item(
				&stencil_i18n::tr!("files_carly.files_phone_acts.move"),
				Icon::FolderGo,
				move |app| move_picker(app, vec![r8.clone()]),
			));
			v.push(item(&stencil_i18n::tr!("files_carly.files_phone_acts.select"), Icon::Check, {
				let r = rel.clone();
				move |app| select(app, Some(r.clone()))
			}));
			v.push(
				item(
					&stencil_i18n::tr!("files_carly.files_phone_acts.move_to_trash"),
					Icon::Trash,
					move |app| trash(app, vec![r9.clone()], None),
				)
				.bad()
				.gap(),
			);
			v
		},
		Target::Change { path, staged } => super::changed::lift_items(path, *staged)
			.into_iter()
			.map(|(label, icon, bad, f)| Item { label: label.to_owned(), icon, bad, gap: bad, run: f })
			.collect(),
		other => super::branches::lift_items(app, other)
			.into_iter()
			.map(|(label, icon, bad, f)| Item { label, icon, bad, gap: bad, run: f })
			.collect(),
	}
}

/// Fills the lift's menu with `items` (staggered 30ms apart).
fn fill_menu(app: &mut Tern, items: Vec<Item>) {
	let Some(menu) = app.tree.phone.lift.as_ref().map(|l| l.menu) else {
		return;
	};
	let ui = &mut app.ui;
	ui.clear_children(menu);
	for (k, it) in items.into_iter().enumerate() {
		if it.gap && k > 0 {
			ui!(ui, menu => <div class="fb-mgap" role="separator"/>);
		}
		let run = it.run.clone();
		let b = ui!(ui, menu =>
			<button class="fb-mi tp-press" type="button" role="menuitem"
				on:click={move |app: &mut Tern, _| {
					let run = run.clone();
					fold_lift(app, move |app| run(app));
				}}>
				<span class="fb-mi-l">{it.label.clone()}</span>
			</button>
		)
		.root;
		ui.toggle_class(b, "bad", it.bad);
		ui.style(b).var("--i", k as u32);
		let i = ui!(ui, b => <span class="fb-mi-i" aria-hidden="true"/>).root;
		Component::<Tern>::mount(it.icon, ui, i);
	}
}

/// Copy Path ›: the menu turns into Copy Path · Copy Relative Path · Copy
/// Name.
fn copy_menu(app: &mut Tern, rel: &[u8]) {
	let Some((_, abs)) = super::abs(app, rel) else {
		return;
	};
	let rel_s = String::from_utf8_lossy(rel).into_owned();
	let name = super::leaf(app, rel);
	let abs_s = abs.to_string_lossy().into_owned();
	let items = vec![
		item(&stencil_i18n::tr!("files_carly.files_phone_acts.copy_path"), Icon::Copy, move |app| {
			copy_text(app, &abs_s, &stencil_i18n::tr!("files_carly.files_phone_acts.copied_path"))
		}),
		item(
			&stencil_i18n::tr!("files_carly.files_phone_acts.copy_relative_path"),
			Icon::Copy,
			move |app| {
				copy_text(
					app,
					&rel_s,
					&stencil_i18n::tr!("files_carly.files_phone_acts.copied_relative_path"),
				);
			},
		),
		item(&stencil_i18n::tr!("files_carly.files_phone_acts.copy_name"), Icon::Copy, move |app| {
			copy_text(app, &name, &stencil_i18n::tr!("files_carly.files_phone_acts.copied_name"))
		}),
	];
	// The lift stays: this item opens the next menu in its place.
	let lift = app.tree.phone.lift.is_some();
	if !lift {
		return;
	}
	fill_menu(app, items);
}

/// The lift folds back, then `then` runs (Copy Path opens its own items).
fn fold_lift(app: &mut Tern, then: impl FnOnce(&mut Tern) + 'static) {
	let keeps = app
		.tree
		.phone
		.lift
		.as_ref()
		.map(|l| app.ui.children(l.menu).len());
	// Copy Path's items replace the menu: run at once, keep the lift.
	then_or_close(app, keeps, then);
}

/// Runs `then`; when it didn't refill the lift's menu, the lift closes
/// first.
fn then_or_close(app: &mut Tern, before: Option<usize>, then: impl FnOnce(&mut Tern) + 'static) {
	let menu = app.tree.phone.lift.as_ref().map(|l| l.menu);
	let first = menu.and_then(|m| app.ui.children(m).first().copied());
	then(app);
	let same = menu.and_then(|m| app.ui.children(m).first().copied()) == first;
	if same || before.is_none() {
		dismiss_lift(app);
	}
	app.render();
}

/// The lift's preview: a file's head with its changes marked (the peek),
/// a folder's first entries.
fn preview(app: &mut Tern, row: NodeId, target: &Target, pv: NodeId) {
	let file = match target {
		Target::Entry { rel, dir: false } => super::abs(app, rel),
		Target::Change { path, .. } => super::repo(app).map(|repo| (repo.host, repo.root.join(path))),
		Target::Entry { rel, dir: true } => {
			folder_preview(app, rel, pv);
			return;
		},
		_ => {
			app.ui.set_attr(pv, "hidden", true);
			return;
		},
	};
	let Some((host, path)) = file else {
		return;
	};
	app.ui.flush();
	let at = app.ui.rect(pv);
	let from = app.ui.rect(row);
	let side = stencil_ui::gfx::Rect::new(0.0, 0.0, 0.0, 0.0);
	if crate::view::quicklook::open_row(app, &FileRef { host, path }, from, side, false)
		&& let Some((card, _)) = crate::view::quicklook::row_card(app)
	{
		app.ui.add_class(card, "fb-peek");
		app.ui.set_style(
			card,
			stencil_ui::InlineStyle::new()
				.with(stencil_ui::css::Property::Left, at.x)
				.with(stencil_ui::css::Property::Top, at.y)
				.with(stencil_ui::css::Property::Width, at.w)
				.with(stencil_ui::css::Property::Height, at.h),
		);
	}
}

/// A folder's preview: its name, counts and first entries.
fn folder_preview(app: &mut Tern, rel: &[u8], pv: NodeId) {
	let name = super::leaf(app, rel);
	let kids: Vec<(String, bool)> = app
		.session
		.files
		.root()
		.and_then(|r| {
			let n = r.tree.resolve(rel)?;
			(r.tree.load(n) == Load::Loaded).then(|| {
				r.tree
					.kids(n)
					.iter()
					.take(8)
					.map(|&k| (r.tree.name_str(k).into_owned(), r.tree.kind(k).is_dir()))
					.collect()
			})
		})
		.unwrap_or_default();
	let ui = &mut app.ui;
	ui.add_class(pv, "dir");
	let head = ui!(ui, pv => <div class="fb-pv-h"><i:folder/><b>{name}</b></div>).root;
	let _ = head;
	let list = ui!(ui, pv => <div class="fb-pv-l"/>).root;
	for (n, dir) in kids {
		let row = ui!(ui, list => <div class="fb-pv-r">{n}</div>).root;
		ui.toggle_class(row, "dir", dir);
	}
}

/// Closes the lift (and its peek).
fn dismiss_lift(app: &mut Tern) {
	if let Some(l) = app.tree.phone.lift.take() {
		crate::view::quicklook::close(app);
		let root = l.root;
		let _ = l.target;
		app.ui.add_class(root, "leave");
		app.ui.after(200.0, move |app: &mut Tern| {
			if app.ui.contains(root) {
				app.ui.remove(root);
			}
		});
	}
}

/// Closes the lift and a rename (a navigation, Esc, the page closing).
pub fn dismiss(app: &mut Tern) {
	dismiss_lift(app);
	if app.tree.phone.rename.is_some() {
		end_rename(app);
	}
}

// ---------------------------------------------------------- the move picker

/// Opens the folder picker to move `rels` (it starts in their folder).
pub fn move_picker(app: &mut Tern, rels: Vec<Vec<u8>>) {
	if rels.is_empty() {
		return;
	}
	let from = super::parent(&rels[0]).to_vec();
	let title = match rels.as_slice() {
		[one] => format!("Move {}", super::leaf(app, one)),
		many => stencil_i18n::tr!(
			"files_carly.files_phone_acts.count_plural_one_move_item_other_move_items",
			count = many.len()
		),
	};
	let from_label = format!("from {}/", super::leaf(app, &from));
	let spec = Spec::new(title)
		.sub(from_label)
		.dismiss(Dismiss::Cancel)
		.large_only()
		.class("fb-pick")
		.on_close(|app: &mut Tern| app.tree.phone.picker = None);
	phone_sheet::open(app, spec, move |app: &mut Tern, parts| {
		app.tree.phone.picker =
			Some(Picker { moving: rels, dir: from, page: parts.page, stamp: 0 });
		phone_sheet::primary(
			&mut app.ui,
			parts.foot,
			&stencil_i18n::tr!("files_carly.files_phone_acts.move_here"),
			|app: &mut Tern| move_here(app),
		);
		fill_picker(app);
	});
}

/// Refills the picker when the tree changed (a folder listed).
pub fn sync(app: &mut Tern) {
	let stamp = app.session.files.root().map(|r| r.tree.generation());
	if let Some(p) = app.tree.phone.picker.as_ref()
		&& Some(p.stamp) != stamp
	{
		fill_picker(app);
	}
	if !phone_sheet::is_open(app) && app.tree.phone.picker.is_some() {
		app.tree.phone.picker = None;
	}
}

/// Fills the picker's page: crumbs up, the folder's folders (the moving
/// ones dimmed), New Folder.
fn fill_picker(app: &mut Tern) {
	let Some(p) = app.tree.phone.picker.as_ref() else {
		return;
	};
	let (page, dir, moving) = (p.page, p.dir.clone(), p.moving.clone());
	let Some(root) = app.session.files.root() else {
		return;
	};
	let tree = &root.tree;
	let stamp = tree.generation();
	let node = if dir.is_empty() {
		Some(tree.root())
	} else {
		tree.resolve(&dir)
	};
	let mut folders: Vec<(String, Vec<u8>)> = Vec::new();
	let mut ask = None;
	if let Some(n) = node {
		if tree.load(n) == Load::Loaded {
			let view = filetree::view_of(&app.session.settings.file_tree);
			for &k in tree.kids(n) {
				if tree.kind(k).is_dir() && view.shows(tree, k) {
					let name = tree.name_str(k).into_owned();
					folders.push((name.clone(), rows::join(&dir, name.as_bytes())));
				}
			}
		} else if tree.load(n) == Load::Unloaded {
			ask = Some(n);
		}
	}
	let root_name = super::root_name(app);
	if let Some(n) = ask {
		app.session
			.files
			.list(n, stencil_files::proto::Prio::Reveal);
	}
	if let Some(p) = app.tree.phone.picker.as_mut() {
		p.stamp = stamp;
	}
	let ui = &mut app.ui;
	ui.clear_children(page);
	// Crumbs: each pops the picker to its level.
	let crumbs = ui!(ui, page => <div class="fb-pk-crumbs"/>).root;
	let names: Vec<String> = std::iter::once(root_name)
		.chain(super::parts(&dir).into_iter().map(str::to_owned))
		.collect();
	let mut at = Vec::new();
	let deep = names.len();
	for (k, name) in names.into_iter().enumerate() {
		if k > 0 {
			ui!(ui, crumbs => <span class="fb-sep" aria-hidden="true">"/"</span>);
			if !at.is_empty() {
				at.push(b'/');
			}
			at.extend_from_slice(name.as_bytes());
		}
		if k + 1 == deep {
			ui!(ui, crumbs => <span class="fb-c cur" aria-current="page">{name}</span>);
			continue;
		}
		let c = ui!(ui, crumbs => <button class="fb-c tp-press" type="button">{name}</button>).root;
		let to = at.clone();
		ui.on(c, EventKind::Click, move |app: &mut Tern, _| picker_to(app, to.clone()));
	}
	let group = ui!(ui, page => <div class="fb-pk-list" role="list"/>).root;
	for (name, rel) in folders {
		let here = moving.contains(&rel);
		let row = ui!(ui, group =>
			<button class="fb-pk-row tp-press" type="button" role="listitem">
				<span class="fb-ic" aria-hidden="true"><i:folder/></span>
				<span class="fb-pk-n">{name}</span>
			</button>
		)
		.root;
		if here {
			ui.add_class(row, "src");
			ui.set_attr(row, "disabled", true);
			ui!(ui, row => <span class="fb-pk-s">{stencil_i18n::tr!("files_carly.files_phone_acts.where_they_are_now")}</span>);
			continue;
		}
		ui!(ui, row => <span class="fb-chev" aria-hidden="true"><i:chev-r/></span>);
		ui.on(row, EventKind::Click, move |app: &mut Tern, _| picker_to(app, rel.clone()));
	}
	let into = super::leaf(app, &dir);
	let ui = &mut app.ui;
	ui!(ui, page =>
		<button class="fb-pk-new tp-press" type="button" on:click={|app: &mut Tern, _| picker_new_folder(app)}>
			<i:folder-plus/><span>{stencil_i18n::tr!("files_carly.files_phone_acts.new_folder")}</span><span class="fb-pk-in">{stencil_i18n::tr!("files_carly.files_phone_acts.into_into", into = stencil_i18n::Arg::display(&into))}</span>
		</button>
	);
}

/// Shows folder `rel` in the picker.
fn picker_to(app: &mut Tern, rel: Vec<u8>) {
	if let Some(p) = app.tree.phone.picker.as_mut() {
		p.dir = rel;
		p.stamp = 0;
	}
	fill_picker(app);
}

/// New Folder in the picker: made in the folder it shows, then shown.
fn picker_new_folder(app: &mut Tern) {
	let Some(dir) = app.tree.phone.picker.as_ref().map(|p| p.dir.clone()) else {
		return;
	};
	let name = free(app, &dir, "New Folder");
	let Some((_, path)) = super::abs(app, &rows::join(&dir, name.as_bytes())) else {
		return;
	};
	filetree::run_op(
		&mut app.session,
		Op::Create { path, dir: true },
		stencil_i18n::tr!(
			"files_carly.files_phone_acts.new_folder_name",
			name = stencil_i18n::Arg::display(&name)
		),
		false,
		false,
	);
	picker_to(app, rows::join(&dir, name.as_bytes()));
}

/// `base`, else `base 2`, `base 3`… free in folder `dir`.
#[expect(
	clippy::maybe_infinite_iter,
	reason = "a folder holds finitely many names, so a free one is always found"
)]
fn free(app: &Tern, dir: &[u8], base: &str) -> String {
	if !taken(app, dir, base) {
		return base.to_owned();
	}
	(2u32..)
		.map(|n| format!("{base} {n}"))
		.find(|n| !taken(app, dir, n))
		.unwrap_or_else(|| base.to_owned())
}

/// Move here: the picked entries move into the picker's folder.
fn move_here(app: &mut Tern) {
	let Some(p) = app.tree.phone.picker.take() else {
		return;
	};
	let into_rel = p.dir.clone();
	let items: Vec<PathBuf> = p
		.moving
		.iter()
		.filter(|r| super::parent(r) != into_rel.as_slice())
		.filter_map(|r| super::abs(app, r).map(|(_, p)| p))
		.collect();
	phone_sheet::close(app);
	let Some((_, into)) = super::abs(app, &into_rel) else {
		return;
	};
	if items.is_empty() || items.iter().any(|i| into.starts_with(i)) {
		touch::haptic(app, Haptic::Error);
		return;
	}
	let label = match items.as_slice() {
		[one] => format!(
			"Moved {} to {}/",
			one.file_name()
				.map_or_default(|n| n.to_string_lossy().into_owned()),
			super::leaf(app, &into_rel)
		),
		many => format!("Moved {} items to {}/", many.len(), super::leaf(app, &into_rel)),
	};
	app.tree.phone.picked = None;
	filetree::run_op(&mut app.session, Op::Move { items, into }, label, false, false);
	app.render();
}

// ----------------------------------------------------------------- new sheet

/// + › New File / New Folder: the short sheet over the keyboard.
fn new_sheet(app: &mut Tern, dir: bool) {
	let into = app.tree.phone.dir.clone();
	let spec = Spec::new(stencil_i18n::tr!("files_carly.files_phone_acts.new"))
		.dismiss(Dismiss::Cancel)
		.at(Detent::Medium)
		.class("fb-new")
		.on_close(|app: &mut Tern| app.tree.phone.draft = None);
	phone_sheet::open(app, spec, move |app: &mut Tern, parts| {
		let page = parts.page;
		let seg = Segmented::default()
			.option("file", stencil_i18n::tr!("files_carly.files_phone_acts.file"))
			.option("folder", stencil_i18n::tr!("files_carly.files_phone_acts.folder"))
			.value(if dir { "folder" } else { "file" })
			.on_change(|app: &mut Tern, v: &str| {
				touch::haptic(app, Haptic::Selection);
				let folder = v == "folder";
				if let Some(d) = app.tree.phone.draft.as_mut() {
					d.dir = folder;
				}
				check_new(app);
			})
			.mount(&mut app.ui, page);
		app.ui.add_class(seg.root, "mode-seg");
		app.ui.add_class(seg.root, "fb-new-seg");
		let base = if dir {
			"untitled folder"
		} else {
			"untitled.txt"
		};
		let name = free(app, &into, base);
		let ui = &mut app.ui;
		let field = ui.create(Tag::Input);
		ui.add_class(field, "fb-new-f");
		ui.set_attr(field, "type", "text");
		ui.set_attr(field, "spellcheck", "false");
		ui.set_attr(field, "autocapitalize", "off");
		ui.set_attr(field, "aria-label", stencil_i18n::tr!("files_carly.files_phone_acts.name"));
		ui.append(page, field);
		ui.set_input_value(field, &name);
		ui.on(field, EventKind::Input, |app: &mut Tern, _: &mut Event| {
			check_new(app);
		});
		ui.on(field, EventKind::KeyDown, |app: &mut Tern, ev: &mut Event| {
			if ev.key == Some(Key::Enter) {
				ev.prevent();
				create(app);
			}
		});
		let msg = ui!(ui, page => <div class="fb-new-msg" role="alert" hidden/>).root;
		let dest = ui!(ui, page =>
			<button class="fb-new-dest tp-press" type="button" on:click={|app: &mut Tern, _| choose_dest(app)}>
				<i:folder/><span ref=path class="fb-new-p"/><span class="fb-chev" aria-hidden="true"><i:chev-r/></span>
			</button>
		);
		let go = phone_sheet::primary(
			&mut app.ui,
			parts.foot,
			&stencil_i18n::tr!("files_carly.files_phone_acts.create"),
			|app: &mut Tern| create(app),
		);
		app.tree.phone.draft = Some(Draft { dir, into, field, msg, dest: dest.path, go });
		show_dest(app);
		app.ui.focus(field);
		// The caret before the extension: the stem selected, as a rename's.
		let stem = name.find('.').filter(|&i| i > 0).unwrap_or(name.len());
		app.ui
			.select_input_range(field, 0, name[..stem].chars().count());
	});
}

/// Shows the draft's destination.
fn show_dest(app: &mut Tern) {
	let Some((dest, into)) = app
		.tree
		.phone
		.draft
		.as_ref()
		.map(|d| (d.dest, d.into.clone()))
	else {
		return;
	};
	let root = super::root_name(app);
	let path = if into.is_empty() {
		format!("in {root}/")
	} else {
		format!("in {root}/{}/", String::from_utf8_lossy(&into))
	};
	crate::view::place::path(&mut app.ui, dest, &path);
}

/// Checks the draft's name: a taken one is said, Create dims (an error
/// tick as it becomes taken).
fn check_new(app: &mut Tern) -> bool {
	let Some((field, msg, go, into)) = app
		.tree
		.phone
		.draft
		.as_ref()
		.map(|d| (d.field, d.msg, d.go, d.into.clone()))
	else {
		return false;
	};
	let name = app.ui.input_value(field).to_owned();
	let problem = match validate_name(&name) {
		Err(e) => Some(e.to_string()),
		Ok(()) if taken(app, &into, &name) => Some(String::from("taken")),
		Ok(()) => None,
	};
	let was = !app.ui.has_class(field, "bad");
	let ui = &mut app.ui;
	ui.toggle_class(field, "bad", problem.is_some());
	ui.toggle_class(go, "off", problem.is_some());
	match &problem {
		Some(p) if p == "taken" => say_taken(ui, msg, &name),
		Some(p) => {
			ui.clear_children(msg);
			ui.append_text(msg, p);
			ui.remove_attr(msg, "hidden");
		},
		None => ui.set_attr(msg, "hidden", true),
	}
	if was && problem.is_some() {
		touch::haptic(app, Haptic::Error);
	}
	problem.is_none()
}

/// Create: makes the entry where the draft says; the new row flashes where
/// it sorts.
fn create(app: &mut Tern) {
	if !check_new(app) {
		return;
	}
	let Some((field, dir, into)) = app
		.tree
		.phone
		.draft
		.as_ref()
		.map(|d| (d.field, d.dir, d.into.clone()))
	else {
		return;
	};
	let name = app.ui.input_value(field).to_owned();
	let rel = rows::join(&into, name.as_bytes());
	let Some((_, path)) = super::abs(app, &rel) else {
		return;
	};
	phone_sheet::close(app);
	let what = if dir { "folder" } else { "file" };
	if !dir {
		app.tree.phone.fresh = Some(rel.clone());
	}
	app.tree.phone.flash = Some(rel);
	if app.tree.phone.dir != into {
		super::push(app, into);
	}
	filetree::run_op(
		&mut app.session,
		Op::Create { path, dir },
		stencil_i18n::tr!(
			"files_carly.files_phone_acts.new_what_name",
			what = stencil_i18n::Arg::display(&what),
			name = stencil_i18n::Arg::display(&name)
		),
		false,
		false,
	);
	app.render();
}

/// The destination: a page of the New sheet listing folders; Use This
/// Folder takes the one shown.
fn choose_dest(app: &mut Tern) {
	let Some(into) = app.tree.phone.draft.as_ref().map(|d| d.into.clone()) else {
		return;
	};
	phone_sheet::push(
		app,
		stencil_i18n::tr!("files_carly.files_phone_acts.where"),
		move |app: &mut Tern, page| fill_dest(app, page, into),
	);
}

/// Fills the destination page with folder `dir`'s folders.
fn fill_dest(app: &mut Tern, page: NodeId, dir: Vec<u8>) {
	let folders: Vec<(String, Vec<u8>)> = {
		let Some(root) = app.session.files.root() else {
			return;
		};
		let tree = &root.tree;
		let node = if dir.is_empty() {
			Some(tree.root())
		} else {
			tree.resolve(&dir)
		};
		node
			.filter(|&n| tree.load(n) == Load::Loaded)
			.map_or_default(|n| {
				tree
					.kids(n)
					.iter()
					.filter(|&&k| tree.kind(k).is_dir())
					.map(|&k| {
						let name = tree.name_str(k).into_owned();
						let rel = rows::join(&dir, name.as_bytes());
						(name, rel)
					})
					.collect()
			})
	};
	let label = super::leaf(app, &dir);
	let ui = &mut app.ui;
	ui.clear_children(page);
	let group =
		phone_sheet::group(ui, page, &stencil_i18n::tr!("files_carly.files_phone_acts.folders"));
	let here = dir.clone();
	phone_sheet::Row::new(stencil_i18n::tr!(
		"files_carly.files_phone_acts.use_label",
		label = stencil_i18n::Arg::display(&label)
	))
	.icon(Icon::Check)
	.on_click(move |app: &mut Tern| {
		let here = here.clone();
		if let Some(d) = app.tree.phone.draft.as_mut() {
			d.into = here;
		}
		phone_sheet::pop(app);
		show_dest(app);
		check_new(app);
	})
	.mount(ui, group);
	if !dir.is_empty() {
		let up = super::parent(&dir).to_vec();
		phone_sheet::Row::new(stencil_i18n::tr!("files_carly.files_phone_acts.up_a_folder"))
			.icon(Icon::Back)
			.on_click(move |app: &mut Tern| fill_dest(app, page, up.clone()))
			.mount(ui, group);
	}
	let list = phone_sheet::group(
		ui,
		page,
		&stencil_i18n::tr!("files_carly.files_phone_acts.in_this_folder"),
	);
	for (name, rel) in folders {
		phone_sheet::Row::new(name)
			.icon(Icon::Folder)
			.chevron()
			.on_click(move |app: &mut Tern| {
				if let Some(n) = app.session.files.root().and_then(|r| r.tree.resolve(&rel))
					&& app
						.session
						.files
						.root()
						.is_some_and(|r| r.tree.load(n) != Load::Loaded)
				{
					app.session
						.files
						.list(n, stencil_files::proto::Prio::Reveal);
				}
				fill_dest(app, page, rel.clone());
			})
			.mount(ui, list);
	}
}
