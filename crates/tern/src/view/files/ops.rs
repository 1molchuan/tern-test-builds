//! File operations from the tree (plan §4.11).
//!
//! The inline rename field and the phantom new entry, trash, copy / cut /
//! paste, undo, the path and terminal helpers and Quick Look, plus the toasts
//! the engines' outcomes become.
//!
//! The rename field is one `input.ft-rename` floating over the row's label
//! inside `.ft-main` (never in the row pool, so recycling can't destroy
//! it), with `div.ft-rename-msg` under it for validation; a new entry is the
//! same field at the row where the item will sort, with `.phantom`.

use std::path::{Path, PathBuf};

use stencil_files::{
	ops::{Op, validate_name},
	sort,
};
use stencil_kit::{TREE_ROW, ToastLevel};
use stencil_ui::{Event, EventKind, Key, NodeId, Tag};
use stencil_window::{ClipboardData, DialogId, DialogResult, MessageBox, MessageKind};

use super::{Tern, file, input};
use crate::{
	filetree,
	session::{file::FileRef, hosts},
};

/// The files view's operation state ([`super::TreeView::ops`]).
#[derive(Default)]
pub struct OpsState {
	/// The rename field showing.
	field:             Option<Field>,
	/// The body's scroll listener that keeps the field over its row.
	attached:          bool,
	/// Paths copied from the tree (⌘C), pasted by ⌘V.
	copied:            Option<(hosts::HostId, Vec<PathBuf>)>,
	/// The preview block Space opened and the file it shows.
	quick:             Option<(FileRef, u64)>,
	/// Message boxes waiting for an answer.
	asks:              Vec<(DialogId, Ask)>,
	/// A remote trash in flight: its host and items (a "no trash" failure
	/// offers a permanent delete).
	trashing:          Option<(hosts::HostId, Vec<PathBuf>)>,
	/// ⌘V waits for the pasteboard: the window's next sync reads it and
	/// calls [`paste_clipboard`].
	pub paste_pending: bool,
}

/// The inline name field.
struct Field {
	/// `input.ft-rename`.
	input: NodeId,
	/// `div.ft-rename-msg`.
	msg:   NodeId,
	/// The row it floats over (a phantom: the row it pushes down).
	row:   usize,
	/// What committing does.
	edit:  Edit,
}

/// What the field edits.
enum Edit {
	/// Renames this entry.
	Rename {
		/// The entry.
		from: PathBuf,
	},
	/// Creates an entry in folder `parent`.
	New {
		/// The folder.
		parent: PathBuf,
		/// A folder rather than a file.
		dir:    bool,
	},
}

/// A question asked by a message box.
enum Ask {
	/// Trash these although some are dirty in an editor block.
	TrashDirty(Vec<PathBuf>),
	/// Delete these permanently (the host has no trash).
	Delete(Vec<PathBuf>),
}

/// Shows an operation's toast: errors in `--bad`, successes offering
/// **Undo ⌘Z** for 6 s when `undo`.
pub fn toast(app: &mut Tern, text: &str, sub: &str, error: bool, undo: bool) {
	if let Some((host, items)) = app.tree.ops.trashing.take()
		&& error
		&& sub.to_lowercase().contains("trash")
	{
		// The host has no trash: offer the permanent delete instead.
		let _ = host;
		confirm_delete(app, items);
		return;
	}
	if error {
		stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, text, sub);
	} else if undo {
		stencil_kit::toast_action(
			&mut app.ui,
			ToastLevel::Success,
			text,
			sub,
			"Undo",
			"⌘Z",
			|app: &mut Tern| {
				self::undo(app, false);
			},
		);
	} else {
		stencil_kit::toast_level(&mut app.ui, ToastLevel::Success, text, sub);
	}
}

/// Undoes (or redoes) the last tree operation; beeps when there is none.
pub fn undo(app: &mut Tern, redo: bool) {
	if filetree::undo(&mut app.session, redo) {
		super::sync(app);
	} else {
		app.system.beep();
	}
}

/// The selected folder, else the selected file's folder, else the root:
/// the folder's row (none for the root) and path.
fn target_dir(app: &Tern) -> Option<(Option<usize>, PathBuf)> {
	let root = app.session.files.root()?;
	let Some(i) = input::cursor(app) else {
		return Some((None, root.key.path.clone()));
	};
	let (_, path, dir) = super::row_path(app, i)?;
	if dir {
		return Some((Some(i), path));
	}
	let (_, flat, _) = root.shown();
	let depth = flat.get(i)?.depth;
	let parent = (0..i)
		.rev()
		.find(|&k| flat.get(k).is_some_and(|r| r.depth < depth));
	let path = path
		.parent()
		.map_or_else(|| root.key.path.clone(), Path::to_path_buf);
	Some((parent, path))
}

/// ⌘N / ⇧⌘N: a phantom entry named `untitled` / `untitled folder` in
/// rename mode where it will sort.
pub fn new_entry(app: &mut Tern, dir: bool) {
	commit_open(app);
	let Some((folder, parent)) = target_dir(app) else {
		return;
	};
	if let Some(f) = folder {
		let open = app.session.files.root().is_some_and(|r| {
			let (tree, flat, _) = r.shown();
			flat.get(f).is_some_and(|row| tree.is_open(row.tail))
		});
		if !open {
			input::toggle_row(app, f, false);
		}
	}
	let Some(root) = app.session.files.root() else {
		return;
	};
	let (tree, flat, _) = root.shown();
	let (dir_node, start, end, depth) = match folder.and_then(|f| flat.get(f).map(|r| (f, r))) {
		Some((f, row)) => (row.tail, f + 1, flat.subtree_end(f), row.depth + 1),
		None => (tree.root(), 0, flat.len(), 0),
	};
	let base = if dir { "untitled folder" } else { "untitled" };
	let name = free_name(base, |n| {
		tree.child(dir_node, n.as_bytes(), true).is_some()
			|| tree.child(dir_node, n.as_bytes(), false).is_some()
	});
	let row = (start..end)
		.find(|&k| {
			flat.get(k).is_some_and(|r| {
				r.depth == depth
					&& sort::order(dir, name.as_bytes(), tree.kind(r.node).is_dir(), tree.name(r.node))
						.is_lt()
			})
		})
		.unwrap_or(end);
	let label = if dir {
		"New folder name"
	} else {
		"New file name"
	};
	show_field(app, row, depth, &name, label, dir, Edit::New { parent, dir });
}

/// `base`, else `base 2`, `base 3`… until `taken` says no.
fn free_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
	if !taken(base) {
		return base.to_owned();
	}
	let mut n = 2u32;
	loop {
		let name = format!("{base} {n}");
		if !taken(&name) {
			return name;
		}
		n += 1;
	}
}

/// F2: renames the cursor row.
pub fn rename_cursor(app: &mut Tern) {
	match input::cursor(app) {
		Some(i) => rename_row(app, i),
		None => app.system.beep(),
	}
}

/// Selects the row showing `path` and renames it (a single suffixed paste).
pub fn rename_path(app: &mut Tern, path: &Path) {
	let Some(root) = app.session.files.root() else {
		return;
	};
	let Some(rel) = filetree::under_root(root, root.key.host, path) else {
		return;
	};
	let (tree, flat, _) = root.shown();
	let Some(node) = tree.resolve(&rel) else {
		return;
	};
	let Some(i) = flat.find(tree, node) else {
		return;
	};
	input::select_only(app, i);
	rename_row(app, i);
}

/// Opens the rename field over row `i`.
fn rename_row(app: &mut Tern, i: usize) {
	commit_open(app);
	let Some((_, path, dir)) = super::row_path(app, i) else {
		return;
	};
	let Some(depth) = app
		.session
		.files
		.root()
		.and_then(|r| r.shown().1.get(i))
		.map(|r| r.depth)
	else {
		return;
	};
	let name = path
		.file_name()
		.map(|n| n.to_string_lossy().into_owned())
		.unwrap_or_default();
	super::scroll_to(app, i, false);
	show_field(app, i, depth, &name, &format!("Rename {name}"), dir, Edit::Rename { from: path });
}

/// The chars of `name` preselected for renaming: the stem (before the
/// first dot past the start) for files; everything for folders and
/// dotfiles.
fn stem_range(name: &str, dir: bool) -> (usize, usize) {
	let all = name.chars().count();
	if dir || name.starts_with('.') {
		return (0, all);
	}
	(
		0,
		name
			.chars()
			.position(|c| c == '.')
			.filter(|&p| p > 0)
			.unwrap_or(all),
	)
}

/// Mounts the field over row `row` at indent `depth`.
fn show_field(
	app: &mut Tern,
	row: usize,
	depth: u16,
	name: &str,
	aria: &str,
	dir: bool,
	edit: Edit,
) {
	let body = app.tree.body;
	let Some(main) = app.ui.parent(body) else {
		return;
	};
	let phantom = matches!(edit, Edit::New { .. });
	let ui = &mut app.ui;
	let input = ui.create(Tag::Input);
	ui.add_class(input, "ft-rename");
	ui.toggle_class(input, "phantom", phantom);
	ui.toggle_class(input, "dir", dir);
	ui.set_attr(input, "type", "text");
	ui.set_attr(input, "spellcheck", "false");
	ui.set_attr(input, "aria-label", aria.to_owned());
	ui.set_style_prop(input, "--d", &depth.to_string());
	let msg = ui.create(Tag::Div);
	ui.add_class(msg, "ft-rename-msg");
	ui.set_attr(msg, "role", "alert");
	ui.set_attr(msg, "hidden", true);
	ui.set_style_prop(msg, "--d", &depth.to_string());
	ui.append(main, input);
	ui.append(main, msg);
	ui.set_input_value(input, name);
	let (a, b) = stem_range(name, dir);
	ui.on(input, EventKind::KeyDown, field_key);
	ui.on(input, EventKind::Input, |app: &mut Tern, _| {
		check(app);
	});
	ui.on(input, EventKind::Blur, |app: &mut Tern, _| commit(app));
	ui.focus(input);
	ui.select_input_range(input, a, b);
	if !app.tree.ops.attached {
		app.tree.ops.attached = true;
		app.ui
			.on(body, EventKind::Scroll, |app: &mut Tern, _| place(app));
	}
	app.tree.ops.field = Some(Field { input, msg, row, edit });
	place(app);
}

/// Keeps the field over its row as the body scrolls (the field's px are the
/// sheet's: the scroll offset goes over the zoom).
fn place(app: &mut Tern) {
	let Some(f) = app.tree.ops.field.as_ref() else {
		return;
	};
	let (input, msg) = (f.input, f.msg);
	let scroll = app.ui.node(app.tree.body).scroll[1] / super::zoom::factor(app);
	let top = f.row as f32 * TREE_ROW - scroll;
	app.ui.set_style_prop(input, "top", &format!("{top}px"));
	app.ui
		.set_style_prop(msg, "top", &format!("{}px", top + TREE_ROW));
}

/// ⏎ commits, Esc cancels; other keys stay in the field.
fn field_key(app: &mut Tern, ev: &mut Event) {
	match ev.key {
		Some(Key::Enter) => {
			ev.prevent();
			ev.stop();
			commit(app);
		},
		Some(Key::Escape) => {
			ev.prevent();
			ev.stop();
			close(app);
			super::focus_rows(app);
		},
		_ => ev.stop(),
	}
}

/// Why the typed name can't be used; `None` when it can.
fn problem(app: &Tern) -> Option<String> {
	let f = app.tree.ops.field.as_ref()?;
	let name = app.ui.input_value(f.input);
	let root = app.session.files.root()?;
	let (tree, ..) = root.shown();
	let taken = |path: &Path| {
		filetree::under_root(root, root.key.host, path)
			.is_some_and(|rel| tree.resolve(&rel).is_some())
	};
	match &f.edit {
		Edit::Rename { from, .. } => {
			if let Err(e) = validate_name(name) {
				return Some(e.to_string());
			}
			let old = from
				.file_name()
				.map(|n| n.to_string_lossy())
				.unwrap_or_default();
			let to = from.with_file_name(name);
			(!old.eq_ignore_ascii_case(name) && taken(&to)).then(|| format!("{name} already exists"))
		},
		Edit::New { parent, .. } => {
			for part in name.split('/') {
				if let Err(e) = validate_name(part) {
					return Some(e.to_string());
				}
			}
			taken(&parent.join(name)).then(|| format!("{name} already exists"))
		},
	}
}

/// Shows or hides the validation message; whether the name is usable.
fn check(app: &mut Tern) -> bool {
	let Some(msg) = app.tree.ops.field.as_ref().map(|f| f.msg) else {
		return false;
	};
	let problem = problem(app);
	let ui = &mut app.ui;
	ui.clear_children(msg);
	match &problem {
		Some(text) => {
			ui.append_text(msg, text);
			ui.remove_attr(msg, "hidden");
		},
		None => ui.set_attr(msg, "hidden", true),
	}
	problem.is_none()
}

/// Commits the field (⏎, blur); an unusable name keeps it open on ⏎ and
/// cancels on blur.
fn commit(app: &mut Tern) {
	let Some(input) = app.tree.ops.field.as_ref().map(|f| f.input) else {
		return;
	};
	let blurred = app.ui.focused() != Some(input);
	if !check(app) {
		if blurred {
			close(app);
		} else {
			app.system.beep();
		}
		return;
	}
	let name = app.ui.input_value(input).to_owned();
	let Some(field) = close(app) else { return };
	match field.edit {
		Edit::Rename { from, .. } => {
			let old = from
				.file_name()
				.map(|n| n.to_string_lossy().into_owned())
				.unwrap_or_default();
			if old != name {
				let to = from.with_file_name(&name);
				filetree::run_op(
					&mut app.session,
					Op::Rename { from, to },
					format!("Rename {old}"),
					false,
					false,
				);
			}
		},
		Edit::New { parent, dir } => {
			let path = parent.join(&name);
			let what = if dir { "folder" } else { "file" };
			filetree::run_op(
				&mut app.session,
				Op::Create { path, dir },
				format!("New {what} {name}"),
				!dir,
				false,
			);
		},
	}
	if !blurred {
		super::focus_rows(app);
	}
	super::sync(app);
}

/// Removes the field; what it was.
fn close(app: &mut Tern) -> Option<Field> {
	let field = app.tree.ops.field.take()?;
	app.ui.remove(field.input);
	app.ui.remove(field.msg);
	Some(field)
}

/// Commits a field left open before another one opens.
fn commit_open(app: &mut Tern) {
	if app.tree.ops.field.is_some() {
		commit(app);
	}
}

/// The normalized selection's paths and host.
fn selection(app: &Tern) -> Option<(hosts::HostId, Vec<PathBuf>)> {
	let root = app.session.files.root()?;
	let rows = filetree::top_most(root);
	let paths = if rows.is_empty() {
		input::cursor(app)
			.and_then(|i| super::row_path(app, i))
			.map(|(_, p, _)| vec![p])
			.unwrap_or_default()
	} else {
		filetree::paths_of(root, rows)
	};
	(!paths.is_empty()).then_some((root.key.host, paths))
}

/// "files.rs" for one path, "3 items" for several.
fn count_label(paths: &[PathBuf]) -> String {
	match paths {
		[one] => one
			.file_name()
			.map(|n| n.to_string_lossy().into_owned())
			.unwrap_or_default(),
		many => format!("{} items", many.len()),
	}
}

/// ⌘⌫: moves the selection to the trash, asking first when some of it is
/// dirty in an editor block.
pub fn trash_selection(app: &mut Tern) {
	let Some((host, paths)) = selection(app) else {
		app.system.beep();
		return;
	};
	let dirty: Vec<String> = app
		.session
		.file_block_ids()
		.into_iter()
		.filter_map(|id| app.session.pane(id).and_then(|p| p.file()))
		.filter(|b| {
			b.dirty && b.file.host == host && paths.iter().any(|p| b.file.path.starts_with(p))
		})
		.map(|b| {
			b.file
				.path
				.file_name()
				.map(|n| n.to_string_lossy().into_owned())
				.unwrap_or_default()
		})
		.collect();
	if dirty.is_empty() {
		trash(app, host, paths);
		return;
	}
	let id = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Move to Trash")),
		message:  String::from("Trash files with unsaved changes?"),
		detail:   Some(format!("{}\n\nTheir unsaved changes are lost.", dirty.join("\n"))),
		buttons:  vec![String::from("Move to Trash"), String::from("Cancel")],
		default:  0,
		cancel:   Some(1),
		checkbox: None,
	});
	app.tree.ops.asks.push((id, Ask::TrashDirty(paths)));
}

/// Runs the trash (a remote failure for want of a trash offers a delete).
fn trash(app: &mut Tern, host: hosts::HostId, items: Vec<PathBuf>) {
	let label = format!("Moved {} to Trash", count_label(&items));
	app.tree.ops.trashing = (host != hosts::LOCAL).then(|| (host, items.clone()));
	filetree::run_op(&mut app.session, Op::Trash { items }, label, false, false);
	super::sync(app);
}

/// Asks before deleting `items` permanently.
fn confirm_delete(app: &mut Tern, items: Vec<PathBuf>) {
	let id = app.system.message_box(MessageBox {
		kind:     MessageKind::Warning,
		title:    Some(String::from("Delete")),
		message:  String::from("Delete permanently? This can't be undone."),
		detail:   Some(format!("This host has no Trash. {}", count_label(&items))),
		buttons:  vec![String::from("Delete"), String::from("Cancel")],
		default:  1,
		cancel:   Some(1),
		checkbox: None,
	});
	app.tree.ops.asks.push((id, Ask::Delete(items)));
}

/// A message box answered; whether it was one of ours.
pub fn dialog(app: &mut Tern, id: DialogId, result: &DialogResult) -> bool {
	let Some(at) = app.tree.ops.asks.iter().position(|(d, _)| *d == id) else {
		return false;
	};
	let (_, ask) = app.tree.ops.asks.remove(at);
	let yes = matches!(result, DialogResult::Message { button: 0, .. });
	let Some(host) = app.session.files.root().map(|r| r.key.host) else {
		return true;
	};
	match ask {
		Ask::TrashDirty(items) if yes => trash(app, host, items),
		Ask::Delete(items) if yes => {
			let label = format!("Deleted {}", count_label(&items));
			filetree::run_op(&mut app.session, Op::Delete { items }, label, false, false);
			super::sync(app);
		},
		_ => {},
	}
	true
}

/// ⌘C / ⌘X: the selection onto the pasteboard (local files and the paths
/// as text); a cut dims the rows until pasted or Esc.
pub fn copy(app: &mut Tern, cut: bool) {
	let Some((host, paths)) = selection(app) else {
		app.system.beep();
		return;
	};
	app.system.set_clipboard(ClipboardData {
		text: Some(join_paths(&paths)),
		files: if host == hosts::LOCAL {
			paths.clone()
		} else {
			Vec::new()
		},
		..ClipboardData::default()
	});
	if cut {
		app.session.files.cut = Some((host, paths));
		app.tree.ops.copied = None;
	} else {
		app.session.files.cut = None;
		app.tree.ops.copied = Some((host, paths));
	}
	app.session.files.generation += 1;
	super::sync(app);
}

/// Whether ⌘C copied rows on `host` that ⌘V can paste.
pub fn has_copied(app: &Tern, host: Option<hosts::HostId>) -> bool {
	app.tree
		.ops
		.copied
		.as_ref()
		.is_some_and(|(h, _)| Some(*h) == host)
}

/// Paths one per line.
fn join_paths(paths: &[PathBuf]) -> String {
	paths
		.iter()
		.map(|p| p.to_string_lossy())
		.collect::<Vec<_>>()
		.join("\n")
}

/// ⌘V: asks for the pasteboard; [`paste_clipboard`] pastes it.
pub const fn paste(app: &mut Tern) {
	app.tree.ops.paste_pending = true;
}

/// Pastes into the selected folder (or the selected file's folder).
///
/// The tree's cut rows move, its copied rows copy (when the pasteboard still
/// holds them), else the pasteboard's files (Finder) copy in on a local root.
pub fn paste_clipboard(app: &mut Tern, data: ClipboardData) {
	let Some((_, into)) = target_dir(app) else {
		return;
	};
	let Some(host) = app.session.files.root().map(|r| r.key.host) else {
		return;
	};
	let ours = |paths: &[PathBuf]| data.files.is_empty() || data.files == paths;
	if let Some((h, items)) = app.session.files.cut.clone()
		&& h == host
		&& ours(&items)
	{
		let items: Vec<PathBuf> = items
			.into_iter()
			.filter(|p| p.parent() != Some(into.as_path()))
			.collect();
		if items.is_empty() || items.iter().any(|p| into.starts_with(p)) {
			app.system.beep();
			return;
		}
		let label = format!("Moved {}", count_label(&items));
		filetree::run_op(&mut app.session, Op::Move { items, into }, label, false, false);
		super::sync(app);
		return;
	}
	match app.tree.ops.copied.clone() {
		Some((h, items)) if h == host && ours(&items) => copy_into(app, items, into),
		_ if data.files.is_empty() => app.system.beep(),
		_ if host != hosts::LOCAL => stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Error,
			&format!("Files on {} can't be pasted on a remote host", hosts::THIS_MACHINE),
			&into.to_string_lossy(),
		),
		_ => copy_into(app, data.files, into),
	}
}

/// Copies `items` into `into`; a single copy whose name was taken (the
/// engine suffixes it) opens rename.
fn copy_into(app: &mut Tern, items: Vec<PathBuf>, into: PathBuf) {
	let rename = matches!(items.as_slice(), [one] if one.parent() == Some(into.as_path()) || exists(app, &into.join(one.file_name().unwrap_or_default())));
	let label = format!("Copied {}", count_label(&items));
	filetree::run_op(&mut app.session, Op::Copy { items, into }, label, false, rename);
	super::sync(app);
}

/// Whether the loaded tree has `path`.
fn exists(app: &Tern, path: &Path) -> bool {
	app.session.files.root().is_some_and(|root| {
		filetree::under_root(root, root.key.host, path)
			.is_some_and(|rel| root.shown().0.resolve(&rel).is_some())
	})
}

/// Duplicate (menu): copies each selected entry beside itself.
pub fn duplicate(app: &mut Tern) {
	let Some((_, paths)) = selection(app) else {
		app.system.beep();
		return;
	};
	let mut groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
	for p in paths {
		let parent = p.parent().map(Path::to_path_buf).unwrap_or_default();
		match groups.iter_mut().find(|(g, _)| *g == parent) {
			Some((_, items)) => items.push(p),
			None => groups.push((parent, vec![p])),
		}
	}
	for (into, items) in groups {
		copy_into(app, items, into);
	}
}

/// ⌥⌘C / ⌥⇧⌘C: the selection's paths (relative to the root) as text.
pub fn copy_paths(app: &mut Tern, relative: bool) {
	let Some((_, paths)) = selection(app) else {
		app.system.beep();
		return;
	};
	let base = app
		.session
		.files
		.root()
		.map(|r| r.key.path.clone())
		.unwrap_or_default();
	let paths: Vec<PathBuf> = if relative {
		paths
			.iter()
			.map(|p| {
				p.strip_prefix(&base)
					.map_or_else(|_| p.clone(), Path::to_path_buf)
			})
			.collect()
	} else {
		paths
	};
	app.system
		.set_clipboard(ClipboardData { text: Some(join_paths(&paths)), ..ClipboardData::default() });
	let what = if paths.len() == 1 { "path" } else { "paths" };
	let text = if relative {
		format!("Copied relative {what}")
	} else {
		format!("Copied {what}")
	};
	stencil_kit::toast(&mut app.ui, &text, &paths[0].to_string_lossy());
}

/// The focused pane when it is a terminal block.
fn terminal(app: &Tern) -> Option<u64> {
	app.session
		.focused()
		.filter(|p| p.term.is_some() && p.file().is_none())
		.map(|p| p.id)
}

/// ⌥⏎: types the selection's paths into the focused terminal block
/// (relative to its directory); focus stays in the tree.
pub fn insert_paths(app: &mut Tern) {
	let (Some((_, paths)), Some(id)) = (selection(app), terminal(app)) else {
		app.system.beep();
		return;
	};
	let Some(cwd) = app.session.pane(id).map(|p| p.cwd.clone()) else {
		return;
	};
	let mut text = crate::browse::insert_text(&cwd, &paths);
	text.push(' ');
	app.session.paste_into(id, &text);
	app.render();
}

/// ⇧⏎: `cd` into the folder (or the file's folder) in the focused terminal
/// block when it waits at its prompt.
pub fn cd_here(app: &mut Tern) {
	let Some((_, dir)) = target_dir(app) else {
		return;
	};
	let Some(id) = terminal(app) else {
		app.system.beep();
		return;
	};
	let Some(pane) = app.session.pane(id) else {
		return;
	};
	if pane.running.is_some() || !pane.at_prompt() {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			"Busy — ⌥⏎ inserts the path instead",
			"",
		);
		return;
	}
	let line = format!("cd {}\r", crate::browse::insert_text(&pane.cwd, &[dir]));
	if let Some(term) = app.session.pane_mut(id).and_then(|p| p.term.as_mut()) {
		term.write(line.as_bytes());
	}
	app.render();
}

/// ⌘T: a new tab in the folder (or the file's folder).
pub fn new_tab_here(app: &mut Tern) {
	let Some((_, dir)) = target_dir(app) else {
		return;
	};
	app.session.new_tab_in(dir);
	app.render();
}

/// Split here: a shell block beside the focused one in the folder.
pub fn split_here(app: &mut Tern) {
	let Some((_, dir)) = target_dir(app) else {
		return;
	};
	app.session.split_in(crate::layout::Axis::Row, dir);
	app.render();
}

/// ⌥⌘R: the selection in Finder (local roots only).
pub fn reveal_in_finder(app: &mut Tern) {
	match selection(app) {
		Some((hosts::LOCAL, paths)) => app.system.reveal_path(paths[0].clone()),
		_ => app.system.beep(),
	}
}

/// Space: a file previews (focus stays) and Space again on it closes that
/// preview (Quick Look); a folder toggles.
pub fn quick_look(app: &mut Tern, row: usize) {
	let Some((host, path, dir)) = super::row_path(app, row) else {
		return;
	};
	if dir {
		input::toggle_row(app, row, false);
		return;
	}
	let file = FileRef { host, path };
	if let Some((shown, block)) = app.tree.ops.quick.take()
		&& shown == file
		&& app
			.session
			.pane(block)
			.and_then(|p| p.file())
			.is_some_and(|b| b.file == file)
	{
		file::close_pane(app, block);
		app.render();
		super::focus_rows(app);
		return;
	}
	if let Some(block) = file::open(app, file::Open::new(file.clone(), file::Where::Preview)) {
		app.tree.ops.quick = Some((file, block));
	}
	super::focus_rows(app);
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn stem_selection_stops_at_the_first_dot_except_for_dotfiles_and_folders() {
		assert_eq!(stem_range("files.rs", false), (0, 5));
		assert_eq!(stem_range("a.tar.gz", false), (0, 1));
		assert_eq!(stem_range(".env", false), (0, 4));
		assert_eq!(stem_range("Makefile", false), (0, 8));
		assert_eq!(stem_range("src.old", true), (0, 7));
		assert_eq!(stem_range("é.txt", false), (0, 1));
	}

	#[test]
	fn free_names_count_up_from_two() {
		assert_eq!(free_name("untitled", |_| false), "untitled");
		let taken = ["untitled", "untitled 2"];
		assert_eq!(free_name("untitled", |n| taken.contains(&n)), "untitled 3");
	}
}
