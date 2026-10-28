//! The Files pane's native context menus: a row's (file, folder or several
//! items), the empty area's and the header ⋯ button's.
//! Every id starts with `files.`; [`action`] runs them.

use stencil_window::{Action, Menu};

use super::{
	Tern,
	file::{FileRef, Where},
	input, ops,
};
use crate::{
	filetree::{self, RootKey},
	session::hosts,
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

/// Action `id` labeled `label` with keycaps `keys` (Electron syntax, or
/// empty), enabled when `on`.
fn act(id: &str, label: &str, keys: &str, on: bool) -> Action {
	let a = Action::new(id, label).enabled(on);
	if keys.is_empty() { a } else { a.keys(keys) }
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
	let mut m = Menu::new();
	match target {
		Target::File => {
			m = m
				.item(act("files.open", "Open", "Enter", true))
				.item(act("files.open_beside", "Open to the Side", "CmdOrCtrl+Enter", true))
				.item(act("files.open_tab", "Open in New Tab", "Alt+CmdOrCtrl+Enter", true));
			if local {
				m = m.item(act("files.open_default", "Open with Default App", "", true));
			}
			let file = rows.first().and_then(|&i| super::row_path(app, i));
			if file
				.as_ref()
				.is_some_and(|(_, path, dir)| !dir && crate::view::sqlite::opens_as_table(path))
			{
				m = m.item(act("files.open_table", "Open as Table", "", true));
			}
			let openers = file.map_or_else(Vec::new, |(host, path, _)| {
				super::file::openers(app, &FileRef { host, path })
			});
			for (i, (_, title)) in openers.into_iter().enumerate() {
				m = m.item(act(
					&format!("files.open_with.{i}"),
					&format!("Open with {title}"),
					"",
					true,
				));
			}
			m = m
				.separator()
				.item(act("files.insert_path", "Insert Path", "Alt+Enter", terminal))
				.item(act("files.copy_path", "Copy Path", "Alt+CmdOrCtrl+C", true))
				.item(act("files.copy_rel_path", "Copy Relative Path", "Alt+Shift+CmdOrCtrl+C", true));
			if local {
				m =
					m.separator()
						.item(act("files.reveal", "Reveal in Finder", "Alt+CmdOrCtrl+R", true));
			}
		},
		Target::Folder => {
			let open = rows.first().is_some_and(|&i| {
				app.session.files.root().is_some_and(|root| {
					let (tree, flat, _) = root.shown();
					flat.get(i).is_some_and(|r| tree.is_open(r.tail))
				})
			});
			m = m
				.item(act("files.new_file", "New File", "CmdOrCtrl+N", true))
				.item(act("files.new_folder", "New Folder", "Shift+CmdOrCtrl+N", true))
				.separator()
				.item(act("files.new_tab", "New Tab Here", "CmdOrCtrl+T", true))
				.item(act("files.split", "Split Here", "", true))
				.item(act("files.cd", "cd Here", "Shift+Enter", terminal))
				.separator()
				.item(act("files.expand_all", "Expand All", "Alt+Right", true))
				.item(act("files.collapse", "Collapse", "Alt+Left", open))
				.item(act("files.pin_here", "Pin as Root", "", true))
				.separator()
				.item(act("files.copy_path", "Copy Path", "Alt+CmdOrCtrl+C", true))
				.item(act("files.copy_rel_path", "Copy Relative Path", "Alt+Shift+CmdOrCtrl+C", true));
			if local {
				m = m.item(act("files.reveal", "Reveal in Finder", "Alt+CmdOrCtrl+R", true));
			}
		},
		Target::Many(files) => {
			m = m
				.header(format!("{} items", kinds.len()))
				.item(act("files.open", "Open", "Enter", files))
				.item(act("files.open_beside", "Open to the Side", "CmdOrCtrl+Enter", files))
				.separator()
				.item(act("files.insert_path", "Insert Paths", "Alt+Enter", terminal))
				.item(act("files.copy_path", "Copy Paths", "Alt+CmdOrCtrl+C", true))
				.item(act("files.copy_rel_path", "Copy Relative Paths", "Alt+Shift+CmdOrCtrl+C", true));
			if local {
				m =
					m.separator()
						.item(act("files.reveal", "Reveal in Finder", "Alt+CmdOrCtrl+R", true));
			}
		},
	}
	let one = !matches!(target, Target::Many(_));
	m = m
		.separator()
		.item(act("files.rename", "Rename…", "F2", one))
		.item(act("files.duplicate", "Duplicate", "", true))
		.item(act("files.cut", "Cut", "CmdOrCtrl+X", true))
		.item(act("files.copy", "Copy", "CmdOrCtrl+C", true))
		.item(act("files.paste", "Paste", "CmdOrCtrl+V", paste && one))
		.separator()
		.item(act("files.trash", "Move to Trash", "CmdOrCtrl+Backspace", true));
	app.bar.popup(m, x, y);
}

/// The empty area's menu.
pub fn area(app: &mut Tern, x: f32, y: f32) {
	let m = general(app);
	app.bar.popup(m, x, y);
}

/// The header ⋯ button's menu (the empty area's).
pub fn more(app: &mut Tern, x: f32, y: f32) {
	area(app, x, y);
}

/// New file · New folder · Paste · Collapse all · Pin/Follow · Open
/// folder… · the view toggles · Reveal root in Finder.
fn general(app: &Tern) -> Menu {
	let s = &app.session.settings.file_tree;
	let pinned = app
		.session
		.tab()
		.is_some_and(|t| app.session.files.pins.contains_key(&t.id));
	let has_root = app.session.files.root().is_some();
	let mut m = Menu::new()
		.item(act("files.new_file", "New File", "CmdOrCtrl+N", has_root))
		.item(act("files.new_folder", "New Folder", "Shift+CmdOrCtrl+N", has_root))
		.item(act("files.paste", "Paste", "CmdOrCtrl+V", can_paste(app)))
		.separator()
		.item(act("files.collapse_all", "Collapse All", "CmdOrCtrl+Left", has_root))
		.item(act(
			"files.pin",
			if pinned {
				"Follow Focused Block"
			} else {
				"Pin This Folder"
			},
			"",
			has_root,
		))
		.item(act("files.open_folder", "Open Folder…", "", true))
		.separator()
		.item(act("files.hidden", "Show Hidden Files", "Shift+CmdOrCtrl+.", true).checked(s.hidden))
		.item(act("files.ignored", "Show Ignored Files", "", true).checked(s.ignored))
		.item(act("files.search_ignored", "Search Ignored Files", "", true).checked(s.search_ignored))
		.item(act("files.compact", "Compact Folders", "", true).checked(s.compact))
		.item(act("files.reveal_active", "Reveal Active File", "", true).checked(s.reveal));
	if local(app) {
		m = m
			.separator()
			.item(act("files.reveal_root", "Reveal Root in Finder", "", has_root));
	}
	m
}

/// Flips a view setting and saves it (the sync rebuilds the rows).
fn toggle(app: &mut Tern, flip: impl FnOnce(&mut crate::settings::FileTreeSettings)) {
	flip(&mut app.session.settings.file_tree);
	app.session.save_settings();
	app.render();
}

/// Runs menu action `id`; whether it was one of the pane's.
pub fn action(app: &mut Tern, id: &str) -> bool {
	let Some(name) = id.strip_prefix("files.") else {
		return false;
	};
	let cursor = input::cursor(app);
	if let Some(i) = name.strip_prefix("open_with.") {
		let file = cursor.and_then(|i| super::row_path(app, i));
		if let (Some((host, path, false)), Ok(i)) = (file, i.parse::<usize>()) {
			super::file::open_with(app, &FileRef { host, path }, i);
		}
		return true;
	}
	match name {
		"open" => input::open_selection(app, Where::Default, true),
		"open_beside" => input::open_selection(app, Where::Beside, true),
		"open_tab" => input::open_selection(app, Where::Tab, true),
		"open_table" => {
			if let Some((host, path, false)) = cursor.and_then(|i| super::row_path(app, i)) {
				crate::view::sqlite::open_as_table(app, &FileRef { host, path });
			}
		},
		"open_default" => {
			if let Some((hosts::LOCAL, path, _)) = cursor.and_then(|i| super::row_path(app, i)) {
				app.system.open_path(path);
			}
		},
		"insert_path" => ops::insert_paths(app),
		"copy_path" => ops::copy_paths(app, false),
		"copy_rel_path" => ops::copy_paths(app, true),
		"reveal" => ops::reveal_in_finder(app),
		"rename" => ops::rename_cursor(app),
		"duplicate" => ops::duplicate(app),
		"cut" => ops::copy(app, true),
		"copy" => ops::copy(app, false),
		"paste" => ops::paste(app),
		"trash" => ops::trash_selection(app),
		"new_file" => ops::new_entry(app, false),
		"new_folder" => ops::new_entry(app, true),
		"new_tab" => ops::new_tab_here(app),
		"split" => ops::split_here(app),
		"cd" => ops::cd_here(app),
		"expand_all" | "collapse" => {
			let open = cursor.is_some_and(|i| {
				app.session.files.root().is_some_and(|r| {
					let (tree, flat, _) = r.shown();
					flat.get(i).is_some_and(|row| tree.is_open(row.tail))
				})
			});
			if let Some(i) = cursor {
				// Expand all opens deep (re-opening an open folder deep);
				// Collapse closes.
				if name == "expand_all" && open {
					input::toggle_row(app, i, false);
				}
				if name == "expand_all" || open {
					input::toggle_row(app, i, name == "expand_all");
				}
			}
		},
		"pin_here" => {
			if let Some((host, path, true)) = cursor.and_then(|i| super::row_path(app, i)) {
				filetree::pin(&mut app.session, Some(RootKey { host, path }));
				app.render();
			}
		},
		"collapse_all" => super::collapse_all(app),
		"pin" => super::toggle_pin(app),
		"open_folder" => super::open_folder(app),
		"hidden" => toggle(app, |s| s.hidden = !s.hidden),
		"ignored" => toggle(app, |s| s.ignored = !s.ignored),
		"search_ignored" => toggle(app, |s| s.search_ignored = !s.search_ignored),
		"compact" => toggle(app, |s| s.compact = !s.compact),
		"reveal_active" => toggle(app, |s| s.reveal = !s.reveal),
		"reveal_root" => {
			if let Some(root) = app
				.session
				.files
				.root()
				.filter(|r| r.key.host == hosts::LOCAL)
			{
				let path = root.key.path.clone();
				app.system.reveal_path(path);
			}
		},
		_ => return false,
	}
	true
}
