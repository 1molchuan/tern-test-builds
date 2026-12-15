//! The Files pane's context menus, as the house popover
//! ([`crate::view::menus`]): a row's (file, folder or several items), the
//! empty area's and the header ⋯ button's (with Sort By).

use stencil_kit::MenuItem;
use stencil_tern_icons::Icon;
use stencil_ui::NodeId;

use super::{
	Tern,
	file::{FileRef, Where},
	input, ops,
};
use crate::{
	filetree::{self, RootKey},
	session::hosts,
	settings::{FileTreeSettings, FilesSort},
	view::{commands::Command, menus},
};

/// What the menu's rows act on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
	/// One file.
	File,
	/// One folder.
	Folder,
	/// Several entries (`true`: all files).
	Many(bool),
}

/// Row `label` with icon `icon` and the chord `keys` as keybinds spell it
/// (`alt+cmd+enter`; empty: none), running `run`.
fn row(label: &str, icon: Icon, keys: &str, run: impl Fn(&mut Tern) + 'static) -> MenuItem {
	let run = std::rc::Rc::new(run);
	let row = MenuItem::new(label).lead(icon).on_click(move |doc| {
		let run = run.clone();
		crate::view::defer(doc, move |app| run(app));
	});
	if keys.is_empty() {
		row
	} else {
		row.sub(menus::spelled(keys))
	}
}

/// Copy Path and Copy Relative Path (`Paths` for several entries).
fn copy_rows(many: bool) -> [MenuItem; 2] {
	[
		row(
			&stencil_i18n::tr!(
				"files_carly.files_menu.many_select_true_copy_paths_other_copy_path",
				many = many
			),
			Icon::Copy,
			"alt+cmd+c",
			|app| ops::copy_paths(app, false),
		),
		row(
			&stencil_i18n::tr!(
				"files_carly.files_menu.many_select_true_copy_relative_paths_other_copy_relativ",
				many = many
			),
			Icon::Copy,
			"alt+shift+cmd+c",
			|app| {
				ops::copy_paths(app, true);
			},
		),
	]
}

/// Upload Files… and Download for a remote root's rows (`folder`: the
/// menu is a folder's, which takes uploads); none on this machine's.
#[cfg(desktop)]
fn transfer_rows(local: bool, folder: bool) -> Vec<MenuItem> {
	let mut items = Vec::new();
	if !local {
		items.push(MenuItem::separator());
		if folder {
			items.push(row(
				&stencil_i18n::tr!("files_carly.files_menu.upload_files"),
				Icon::ArrowUp,
				"",
				|app| ops::upload_files(app, true),
			));
		}
		items.push(row(
			&stencil_i18n::tr!("files_carly.files_menu.download"),
			Icon::Download,
			"",
			ops::download,
		));
	}
	items
}

/// Reveal in Finder, or the platform's file manager (local roots only).
fn reveal_row() -> MenuItem {
	row(&stencil_platform::reveal_label(), Icon::FolderGo, "alt+cmd+r", ops::reveal_in_finder)
}

/// Whether the shown root is on this Mac.
fn local(app: &Tern) -> bool {
	app.session
		.files
		.root()
		.is_some_and(|r| r.key.host == hosts::LOCAL)
}

/// Whether ⌘V has something to paste into this root.
fn can_paste(app: &Tern) -> bool {
	let host = app.session.files.root().map(|r| r.key.host);
	app.session
		.files
		.cut
		.as_ref()
		.is_some_and(|(h, _)| Some(*h) == host)
		|| ops::has_copied(app, host)
}

/// The row menu for the selection (the pressed row is selected by now).
pub fn rows(app: &mut Tern, x: f32, y: f32) {
	let Some(root) = app.session.files.root() else {
		return;
	};
	let rows = filetree::top_most(root);
	let rows = if rows.is_empty() {
		input::cursor(app).into_iter().collect()
	} else {
		rows
	};
	let kinds: Vec<bool> = rows
		.iter()
		.filter_map(|&i| super::row_path(app, i))
		.map(|(_, _, d)| d)
		.collect();
	let target = match kinds.as_slice() {
		[] => return area(app, x, y),
		[false] => Target::File,
		[true] => Target::Folder,
		many => Target::Many(many.iter().all(|d| !d)),
	};
	let local = local(app);
	let paste = can_paste(app);
	let terminal = app
		.session
		.focused()
		.is_some_and(|p| p.term.is_some() && p.file().is_none());
	let mut items = Vec::new();
	match target {
		Target::File => {
			items.extend([
				row(&stencil_i18n::tr!("files_carly.files_menu.open"), Icon::File, "enter", |app| {
					input::open_selection(app, Where::Default, true);
				}),
				row(
					&stencil_i18n::tr!("files_carly.files_menu.open_to_the_side"),
					Icon::Split,
					"cmd+enter",
					|app| {
						input::open_selection(app, Where::Beside, true);
					},
				),
				row(
					&stencil_i18n::tr!("files_carly.files_menu.open_in_new_tab"),
					Command::NewTab.icon(),
					"alt+cmd+enter",
					|app| {
						input::open_selection(app, Where::Tab, true);
					},
				),
			]);
			if let Some((host, path, _)) = rows.first().and_then(|&i| super::row_path(app, i)) {
				if local {
					let path = path.clone();
					items.push(row(
						&stencil_i18n::tr!("files_carly.files_menu.open_with_default_app"),
						Icon::Open,
						"",
						move |app| {
							app.system.open_path(path.clone());
						},
					));
				}
				let file = FileRef { host, path };
				for (i, (_, block)) in super::file::openers(app, &file).into_iter().enumerate() {
					let title = block.localized_title();
					let file = file.clone();
					items.push(row(
						&stencil_i18n::tr!("files_carly.files_menu.open_with_title", title = title),
						Icon::Puzzle,
						"",
						move |app| {
							super::file::open_with(app, &file, i);
						},
					));
				}
			}
			items.push(MenuItem::separator());
			if let Some((host, path, _)) = rows.first().and_then(|&i| super::row_path(app, i)) {
				items.push(super::file::send_item(&FileRef { host, path }, true));
			}
			items.push(
				row(
					&stencil_i18n::tr!("files_carly.files_menu.insert_path"),
					Icon::PathInsert,
					"alt+enter",
					ops::insert_paths,
				)
				.disabled(!terminal),
			);
			items.extend(copy_rows(false));
			if local {
				items.extend([MenuItem::separator(), reveal_row()]);
			}
		},
		Target::Folder => {
			let open = rows.first().is_some_and(|&i| {
				app.session.files.root().is_some_and(|root| {
					let (tree, flat, _) = root.shown();
					flat.get(i).is_some_and(|r| tree.is_open(r.tail))
				})
			});
			items.extend([
				row(
					&stencil_i18n::tr!("files_carly.files_menu.new_file"),
					Icon::FilePlus,
					"cmd+n",
					|app| ops::new_entry(app, false),
				),
				row(
					&stencil_i18n::tr!("files_carly.files_menu.new_folder"),
					Icon::FolderPlus,
					"shift+cmd+n",
					|app| ops::new_entry(app, true),
				),
				MenuItem::separator(),
				row(
					&stencil_i18n::tr!("files_carly.files_menu.new_tab_here"),
					Command::NewTab.icon(),
					"cmd+t",
					ops::new_tab_here,
				),
				row(
					&stencil_i18n::tr!("files_carly.files_menu.split_here"),
					Icon::Split,
					"",
					ops::split_here,
				),
				row(
					&stencil_i18n::tr!("files_carly.files_menu.cd_here"),
					Icon::Terminal,
					"shift+enter",
					ops::cd_here,
				)
				.disabled(!terminal),
				row(
					&stencil_i18n::tr!("files_carly.files_menu.find_in_folder"),
					Icon::Search,
					"",
					find_in_folder,
				),
				MenuItem::separator(),
				row(
					&stencil_i18n::tr!("files_carly.files_menu.expand_all"),
					Icon::Unfold,
					"alt+right",
					|app| fold(app, true),
				),
				row(
					&stencil_i18n::tr!("files_carly.files_menu.collapse"),
					Icon::FolderMinus,
					"alt+left",
					|app| fold(app, false),
				)
				.disabled(!open),
				row(&stencil_i18n::tr!("files_carly.files_menu.pin_as_root"), Icon::Pin, "", pin_here),
				MenuItem::separator(),
			]);
			items.extend(copy_rows(false));
			if local {
				items.push(reveal_row());
			}
		},
		Target::Many(files) => {
			items.extend([
				MenuItem::section(format!("{} items", kinds.len())),
				row(&stencil_i18n::tr!("files_carly.files_menu.open"), Icon::File, "enter", |app| {
					input::open_selection(app, Where::Default, true);
				})
				.disabled(!files),
				row(
					&stencil_i18n::tr!("files_carly.files_menu.open_to_the_side"),
					Icon::Split,
					"cmd+enter",
					|app| {
						input::open_selection(app, Where::Beside, true);
					},
				)
				.disabled(!files),
				MenuItem::separator(),
				row(
					&stencil_i18n::tr!("files_carly.files_menu.insert_paths"),
					Icon::PathInsert,
					"alt+enter",
					ops::insert_paths,
				)
				.disabled(!terminal),
			]);
			items.extend(copy_rows(true));
			if local {
				items.extend([MenuItem::separator(), reveal_row()]);
			}
		},
	}
	#[cfg(desktop)]
	items.extend(transfer_rows(local, target == Target::Folder));
	if super::order::manual(app) {
		items.extend([
			MenuItem::separator(),
			row(
				&stencil_i18n::tr!("files_carly.files_menu.move_up"),
				Icon::ArrowUp,
				"shift+cmd+up",
				|app| super::order::move_selection(app, false),
			)
			.disabled(!super::order::can_move(app, false)),
			row(
				&stencil_i18n::tr!("files_carly.files_menu.move_down"),
				Icon::ArrowDown,
				"shift+cmd+down",
				|app| super::order::move_selection(app, true),
			)
			.disabled(!super::order::can_move(app, true)),
		]);
	}
	let one = !matches!(target, Target::Many(_));
	items.extend([
		MenuItem::separator(),
		row(
			&stencil_i18n::tr!("files_carly.files_menu.rename"),
			Command::Rename.icon(),
			"f2",
			ops::rename_cursor,
		)
		.disabled(!one),
		row(&stencil_i18n::tr!("files_carly.files_menu.duplicate"), Icon::Stack, "", ops::duplicate),
		row(&stencil_i18n::tr!("files_carly.files_menu.cut"), Icon::Scissors, "cmd+x", |app| {
			ops::copy(app, true);
		}),
		row(
			&stencil_i18n::tr!("files_carly.files_menu.copy"),
			Command::Copy.icon(),
			"cmd+c",
			|app| ops::copy(app, false),
		),
		row(
			&stencil_i18n::tr!("files_carly.files_menu.paste"),
			Command::Paste.icon(),
			"cmd+v",
			ops::paste,
		)
		.disabled(!(paste && one)),
		MenuItem::separator(),
		row(
			&stencil_i18n::tr!("files_carly.files_menu.move_to_trash"),
			Icon::Trash,
			"cmd+backspace",
			ops::trash_selection,
		),
	]);
	menus::open_at(app, x, y, items);
}

/// The empty area's menu.
pub fn area(app: &mut Tern, x: f32, y: f32) {
	let items = general(app);
	menus::open_at(app, x, y, items);
}

/// The header ⋯ button's menu (the empty area's) under the button
/// `button`, which toggles it.
pub fn more(app: &mut Tern, button: NodeId) {
	let items = general(app);
	menus::toggle_below(app, button, items);
}

/// New file · New folder · Paste · Collapse all · Pin/Follow · Open
/// folder… · the view toggles · Reveal root in Finder.
fn general(app: &Tern) -> Vec<MenuItem> {
	let s = &app.session.settings.file_tree;
	let pinned = app
		.session
		.tab()
		.is_some_and(|t| app.session.files.pins.contains_key(&t.id));
	let has_root = app.session.files.root().is_some();
	let pin = if pinned {
		stencil_i18n::tr!("files_carly.files_menu.follow_focused_block")
	} else {
		stencil_i18n::tr!("files_carly.files_menu.pin_this_folder")
	};
	let mut items = vec![
		row(&stencil_i18n::tr!("files_carly.files_menu.new_file"), Icon::FilePlus, "cmd+n", |app| {
			ops::new_entry(app, false);
		})
		.disabled(!has_root),
		row(
			&stencil_i18n::tr!("files_carly.files_menu.new_folder"),
			Icon::FolderPlus,
			"shift+cmd+n",
			|app| ops::new_entry(app, true),
		)
		.disabled(!has_root),
		row(
			&stencil_i18n::tr!("files_carly.files_menu.paste"),
			Command::Paste.icon(),
			"cmd+v",
			ops::paste,
		)
		.disabled(!can_paste(app)),
		MenuItem::separator(),
		row(
			&stencil_i18n::tr!("files_carly.files_menu.collapse_all"),
			Icon::FolderMinus,
			"cmd+left",
			super::collapse_all,
		)
		.disabled(!has_root),
		row(&pin, Icon::Pin, "", super::toggle_pin).disabled(!has_root),
		row(
			&stencil_i18n::tr!("files_carly.files_menu.open_folder"),
			Icon::FolderGo,
			"",
			super::open_folder,
		),
		MenuItem::separator(),
		MenuItem::submenu(stencil_i18n::tr!("files_carly.files_menu.sort_by"), sort_rows(s))
			.lead(Icon::ListOrdered),
		row(
			&stencil_i18n::tr!("files_carly.files_menu.show_hidden_files"),
			Icon::EyeOff,
			"shift+cmd+.",
			|app| {
				toggle(app, |s| s.hidden = !s.hidden);
			},
		)
		.checked(s.hidden),
		row(
			&stencil_i18n::tr!("files_carly.files_menu.show_ignored_files"),
			Icon::FunnelX,
			"",
			|app| {
				toggle(app, |s| s.ignored = !s.ignored);
			},
		)
		.checked(s.ignored),
		row(
			&stencil_i18n::tr!("files_carly.files_menu.search_ignored_files"),
			Icon::Search,
			"",
			|app| {
				toggle(app, |s| s.search_ignored = !s.search_ignored);
			},
		)
		.checked(s.search_ignored),
		row(&stencil_i18n::tr!("files_carly.files_menu.compact_folders"), Icon::Folder, "", |app| {
			toggle(app, |s| s.compact = !s.compact);
		})
		.checked(s.compact),
		row(&stencil_i18n::tr!("files_carly.files_menu.reveal_active_file"), Icon::Eye, "", |app| {
			toggle(app, |s| s.reveal = !s.reveal);
		})
		.checked(s.reveal),
		row(&stencil_i18n::tr!("files_carly.files_menu.view_tabs"), Icon::Layers, "", |app| {
			toggle(app, |s| s.view_tabs = !s.view_tabs);
		})
		.checked(s.view_tabs),
	];
	if local(app) {
		items.extend([
			MenuItem::separator(),
			row(
				&stencil_platform::in_file_manager_label(&stencil_i18n::tr!(
					"files_carly.files_menu.reveal_root"
				)),
				Icon::FolderGo,
				"",
				reveal_root,
			)
			.disabled(!has_root),
		]);
	} else if has_root {
		#[cfg(desktop)]
		items.extend([
			MenuItem::separator(),
			row(&stencil_i18n::tr!("files_carly.files_menu.upload_files"), Icon::ArrowUp, "", |app| {
				ops::upload_files(app, false);
			}),
		]);
	}
	items
}

/// Sort By: the keys, then the direction (none for a manual order). Picking
/// a date shows the newest first, a name A first.
fn sort_rows(s: &FileTreeSettings) -> Vec<MenuItem> {
	let key = |label: std::borrow::Cow<'static, str>, icon: Icon, sort: FilesSort| {
		row(&label, icon, "", move |app| {
			toggle(app, |s| {
				if s.sort != sort {
					s.sort = sort;
					s.descending = matches!(sort, FilesSort::Modified | FilesSort::Created);
				}
			});
		})
		.checked(s.sort == sort)
	};
	let manual = s.sort == FilesSort::Manual;
	let direction = |label: std::borrow::Cow<'static, str>, icon: Icon, descending: bool| {
		row(&label, icon, "", move |app| toggle(app, |s| s.descending = descending))
			.checked(!manual && s.descending == descending)
			.disabled(manual)
	};
	vec![
		key(stencil_i18n::tr!("files_carly.files_menu.sort_name"), Icon::Type, FilesSort::Name),
		key(
			stencil_i18n::tr!("files_carly.files_menu.sort_modified"),
			Icon::Clock,
			FilesSort::Modified,
		),
		key(
			stencil_i18n::tr!("files_carly.files_menu.sort_created"),
			Icon::Calendar,
			FilesSort::Created,
		),
		key(stencil_i18n::tr!("files_carly.files_menu.sort_manual"), Icon::Grip, FilesSort::Manual),
		MenuItem::separator(),
		direction(stencil_i18n::tr!("files_carly.files_menu.sort_ascending"), Icon::ArrowUp, false),
		direction(
			stencil_i18n::tr!("files_carly.files_menu.sort_descending"),
			Icon::ArrowDown,
			true,
		),
	]
}

/// Flips a view setting and saves it (the sync rebuilds the rows).
fn toggle(app: &mut Tern, flip: impl FnOnce(&mut FileTreeSettings)) {
	flip(&mut app.session.settings.file_tree);
	app.session.save_settings();
	app.render();
}

/// Expand All (`expand`: opens the cursor folder deep, re-opening an open
/// one deep) or Collapse.
fn fold(app: &mut Tern, expand: bool) {
	let Some(i) = input::cursor(app) else {
		return;
	};
	let open = app.session.files.root().is_some_and(|r| {
		let (tree, flat, _) = r.shown();
		flat.get(i).is_some_and(|row| tree.is_open(row.tail))
	});
	if expand && open {
		input::toggle_row(app, i, false);
	}
	if expand || open {
		input::toggle_row(app, i, expand);
	}
}

/// Pin as Root: the cursor folder becomes the pinned root.
fn pin_here(app: &mut Tern) {
	if let Some((host, path, true)) = input::cursor(app).and_then(|i| super::row_path(app, i)) {
		filetree::pin(&mut app.session, Some(RootKey { host, path }));
		app.render();
	}
}

/// Find in Folder…: the project search pinned to the cursor folder.
fn find_in_folder(app: &mut Tern) {
	if let Some((host, path, true)) = input::cursor(app).and_then(|i| super::row_path(app, i)) {
		crate::view::search::open_folder(app, host, path);
	}
}

/// Reveal Root in Finder (local roots only).
fn reveal_root(app: &mut Tern) {
	let root = app
		.session
		.files
		.root()
		.filter(|r| r.key.host == hosts::LOCAL)
		.map(|r| r.key.path.clone());
	if let Some(path) = root {
		app.system.reveal_path(path);
	}
}
