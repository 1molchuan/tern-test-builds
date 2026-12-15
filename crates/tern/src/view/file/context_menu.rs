//! A file block's menus: its own, its location's folders, and the plugin block
//! types that open its file.

use stencil_plugins::catalog::{BlockType, Entry};

use super::*;

/// Block `id`'s menu at viewport (`x`, `y`) for what was under the pointer
/// (`at`), as the house popover ([`crate::view::menus`]).
///
/// The `⋯` menu, the encoding and line-ending menus (the `⋯` button and the
/// encoding chip toggle theirs), the block's menu ([`block_items`]), a
/// folder crumb's ([`folder_items`]), or the content's context menu: the
/// edit actions that apply there, then the file's.
pub fn menu(app: &mut Tern, id: u64, x: f32, y: f32, at: &MenuContext) {
	use stencil_editor::{ContextCommand as C, encoding_entries, line_ending_entries};
	use stencil_tern_icons::Icon;

	use crate::view::{commands::Command, menus::item};
	if app.session.focus_id() != Some(id) {
		app.session.focus(id);
		app.render();
	}
	let text = app.files.doc_of_block(id).and_then(|d| d.text.clone());
	let stored = text.as_ref().map(|t| t.borrow().meta.stored);
	// Edit action `what` on the view, with the chord `keys` spelled as
	// keybinds spell it (empty: none).
	let edit = |label: &str, icon: Icon, keys: &str, what: C| {
		let row = MenuItem::new(label).lead(icon).on_click(move |doc| {
			crate::view::defer(doc, move |app| {
				if let Some(handle) = file_handle(app, id) {
					stencil_editor::context_command(&mut app.ui, handle.root(), what);
				}
				app.render();
			});
		});
		if keys.is_empty() {
			row
		} else {
			row.sub(crate::view::menus::spelled(keys))
		}
	};
	let (mut items, invoker) = match at {
		MenuContext::More { invoker } => {
			let entries = file_handle(app, id)
				.and_then(|h| h.view(&app.ui))
				.map(|v| v.more_entries(&app.ui, text.as_ref().map(|t| t.borrow()).as_deref()));
			let mut items = entry_items(id, entries.unwrap_or_default());
			let file = app
				.session
				.pane(id)
				.and_then(Pane::file)
				.filter(|b| !b.is_note())
				.map(|b| b.file.clone());
			if let Some(file) = file {
				items.push(MenuItem::separator());
				items.push(send_item(&file, false));
				items.extend(opener_items(app, &file));
			}
			(items, *invoker)
		},
		MenuContext::Encoding { invoker } => {
			(entry_items(id, encoding_entries(stored.map(|m| m.encoding))), *invoker)
		},
		MenuContext::LineEndings => {
			(entry_items(id, line_ending_entries(stored.map(|m| m.eol))), None)
		},
		MenuContext::Text { selection, target, read_only, block, diagram } => {
			let mut items = Vec::new();
			if *selection && !*read_only {
				items.push(edit(
					&stencil_i18n::tr!("files_carly.file_context_menu.cut"),
					Icon::Scissors,
					"cmd+x",
					C::Cut,
				));
			}
			if *selection || *block {
				items.push(edit(
					&stencil_i18n::tr!("files_carly.file_context_menu.copy"),
					Command::Copy.icon(),
					"cmd+c",
					C::Copy,
				));
				// Rendered Markdown copies its text as it reads; its source
				// on request.
				if file_handle(app, id)
					.and_then(|h| h.view(&app.ui))
					.map(FileView::mode)
					== Some(Mode::Rendered)
				{
					items.push(edit(
						&stencil_i18n::tr!("core.menus.copy_as_markdown"),
						Icon::Copy,
						"",
						C::CopyMarkdown,
					));
				}
			}
			if *diagram {
				items.push(edit(
					&stencil_i18n::tr!("files_carly.file_context_menu.copy_image"),
					Icon::Image,
					"",
					C::CopyImage,
				));
				items.push(edit(
					&stencil_i18n::tr!("files_carly.file_context_menu.copy_mermaid_source"),
					Icon::Copy,
					"",
					C::CopySource,
				));
			}
			if !*read_only {
				items.push(edit(
					&stencil_i18n::tr!("files_carly.file_context_menu.paste"),
					Command::Paste.icon(),
					"cmd+v",
					C::Paste,
				));
			}
			items.push(edit(
				&stencil_i18n::tr!("files_carly.file_context_menu.select_all"),
				Icon::Selection,
				"cmd+a",
				C::SelectAll,
			));
			items.push(MenuItem::separator());
			if !*read_only && code_handle(app, id).is_some() {
				items.push(item(Command::InlineAiEdit));
			}
			if *selection {
				items.push(edit(
					&stencil_i18n::tr!("files_carly.file_context_menu.use_selection_for_find"),
					Icon::Search,
					"cmd+e",
					C::FindSelection,
				));
				if send::snippet(app, id).is_some() {
					items.push(item(Command::SendSelectionToAgent));
				}
			} else if let Some(file) = app
				.session
				.pane(id)
				.and_then(Pane::file)
				.filter(|b| !b.is_note())
				.map(|b| b.file.clone())
			{
				items.push(send_item(&file, true));
			}
			lsp::append_symbol_actions(app, id, x, y, &mut items);
			items.push(item(Command::GoToLine));
			if file_handle(app, id)
				.and_then(|h| h.view(&app.ui))
				.is_some_and(|v| v.mode().is_code())
			{
				items.push(item(Command::ToggleGitBlameGutter));
			}
			if let Some(target) = target.clone() {
				let (label, icon) = if matches!(target, OpenTarget::Url(_)) {
					(stencil_i18n::tr!("files_carly.file_context_menu.open_link"), Icon::Link)
				} else {
					(stencil_i18n::tr!("files_carly.file_context_menu.open"), Icon::Open)
				};
				items.push(MenuItem::new(label).lead(icon).on_click(move |doc| {
					let target = target.clone();
					crate::view::defer(doc, move |app| {
						super::code_host::open(app, id, &target, Modifiers::default());
						app.render();
					});
				}));
			}
			(items, None)
		},
		MenuContext::Hex { selection } => {
			let mut items = Vec::new();
			if *selection {
				items.push(edit(
					&stencil_i18n::tr!("files_carly.file_context_menu.copy"),
					Command::Copy.icon(),
					"cmd+c",
					C::Copy,
				));
			}
			items.push(edit(
				&stencil_i18n::tr!("files_carly.file_context_menu.select_all"),
				Icon::Selection,
				"cmd+a",
				C::SelectAll,
			));
			items.push(item(Command::GoToLine));
			(items, None)
		},
		MenuContext::Image { pixel } => {
			let mut items = vec![edit(
				&stencil_i18n::tr!("files_carly.file_context_menu.copy_image"),
				Icon::Copy,
				"cmd+c",
				C::CopyImage,
			)];
			if pixel.is_some() {
				items.push(edit(
					&stencil_i18n::tr!("files_carly.file_context_menu.copy_color"),
					Icon::Image,
					"shift+cmd+c",
					C::CopyColor,
				));
			}
			items.push(item(Command::SaveAs));
			(items, None)
		},
		MenuContext::Block => (block_items(app, id), None),
		MenuContext::Folder(i) => (folder_items(app, id, *i), None),
	};
	let context =
		matches!(at, MenuContext::Text { .. } | MenuContext::Hex { .. } | MenuContext::Image { .. });
	if context {
		items.extend([
			MenuItem::separator(),
			item(Command::CopyFilePath),
			item(Command::CopyRelativePath),
			item(Command::RevealFile),
			item(Command::OpenFileOutside),
			MenuItem::separator(),
			item(Command::ClosePane),
		]);
	}
	match invoker {
		Some(invoker) => {
			crate::view::menus::toggle_at(app, invoker, x, y, items);
		},
		None => {
			crate::view::menus::open_at(app, x, y, items);
		},
	}
}

/// File block `id`'s own menu, from its header or its toolbar (VS Code's
/// editor title menu): save, the file's paths, where else to see or open
/// it, keeping a preview, the pane's moves, close. A note, which has no
/// file, skips the paths and places.
pub(super) fn block_items(app: &Tern, id: u64) -> Vec<MenuItem> {
	use stencil_tern_icons::Icon;

	use crate::view::{commands::Command, menus::item};
	let Some(block) = app.session.pane(id).and_then(Pane::file) else {
		return Vec::new();
	};
	let (file, preview) = (&block.file, block.preview);
	let mut items = vec![item(Command::Save), item(Command::SaveAs), MenuItem::separator()];
	if !file.is_note() {
		let local = crate::session::hosts::on_this_machine(file.host);
		items.extend([
			action_item(
				id,
				&stencil_i18n::tr!("files_carly.file_context_menu.copy_path"),
				Icon::Copy,
				FileAction::CopyPath,
			),
			action_item(
				id,
				&stencil_i18n::tr!("files_carly.file_context_menu.copy_relative_path"),
				Icon::Copy,
				FileAction::CopyRelativePath,
			),
			MenuItem::separator(),
		]);
		if local {
			items.push(action_item(
				id,
				&stencil_platform::reveal_label(),
				Icon::FolderGo,
				FileAction::Reveal,
			));
		}
		items.push(
			MenuItem::new(stencil_i18n::tr!("files_carly.file_context_menu.reveal_in_files"))
				.lead(Command::RevealActiveFile.icon())
				.sub(crate::view::menus::keycaps(Command::RevealActiveFile))
				.on_click(|doc| {
					crate::view::defer(doc, |app| Command::RevealActiveFile.run(app));
				}),
		);
		if local || OPENS_COPIES {
			items.push(action_item(
				id,
				&stencil_i18n::tr!("files_carly.file_context_menu.open_in_default_app"),
				Icon::Open,
				FileAction::OpenOutside,
			));
		}
		items.extend(
			opener_items(app, file)
				.into_iter()
				.map(|row| row.lead(Icon::Puzzle)),
		);
		items.push(MenuItem::separator());
	}
	if preview {
		items.extend([
			MenuItem::new(stencil_i18n::tr!("files_carly.file_context_menu.keep_open"))
				.lead(Icon::Pin)
				.on_click(move |doc| {
					crate::view::defer(doc, move |app| {
						app.session.pin(id);
						app.render();
					});
				}),
			MenuItem::separator(),
		]);
	}
	items.extend([Command::SplitDown, Command::MovePaneToTab, Command::ParkPane].map(item));
	items.extend([MenuItem::separator(), item(Command::ClosePane)]);
	items
}

/// The menu of folder crumb `i` of file block `id`'s location (as a folder
/// in an IDE's navigation bar or Finder's path bar): a shell there, the
/// folder's paths, where else to see it.
pub(super) fn folder_items(app: &mut Tern, id: u64, i: usize) -> Vec<MenuItem> {
	use stencil_tern_icons::Icon;

	use crate::view::commands::Command;
	let Some(file) = app
		.session
		.pane(id)
		.and_then(Pane::file)
		.map(|b| b.file.clone())
	else {
		return Vec::new();
	};
	let Some(dir) = app.crumbs.trail(&file).into_iter().nth(i).map(|s| s.path) else {
		return Vec::new();
	};
	let copy = |label: &str, text: String| {
		MenuItem::new(label).lead(Icon::Copy).on_click(move |doc| {
			let text = text.clone();
			crate::view::defer(doc, move |app| copy_text(app, &text));
		})
	};
	let mut items = Vec::new();
	// A shell starts on the current space's host, which knows no remote
	// `~` spelling.
	if file.host == app.session.current_host() && dir.is_absolute() {
		let (tab, split) = (dir.clone(), dir.clone());
		items.extend([
			MenuItem::new(stencil_i18n::tr!("files_carly.file_context_menu.new_tab_here"))
				.lead(Command::NewTab.icon())
				.on_click(move |doc| {
					let tab = tab.clone();
					crate::view::defer(doc, move |app| {
						app.session.new_tab_in(tab);
						app.render();
					});
				}),
			MenuItem::new(stencil_i18n::tr!("files_carly.file_context_menu.split_here"))
				.lead(Icon::Split)
				.on_click(move |doc| {
					let split = split.clone();
					crate::view::defer(doc, move |app| {
						app.session.split_in(crate::layout::Axis::Row, split);
						app.render();
					});
				}),
			MenuItem::separator(),
		]);
	}
	items.push(copy(
		&stencil_i18n::tr!("files_carly.file_context_menu.copy_path"),
		dir.to_string_lossy().into_owned(),
	));
	if let Ok(rel) = dir.strip_prefix(relative_base(app, &file))
		&& !rel.is_empty()
	{
		items.push(copy(
			&stencil_i18n::tr!("files_carly.file_context_menu.copy_relative_path"),
			rel.to_string_lossy().into_owned(),
		));
	}
	items.push(MenuItem::separator());
	if crate::session::hosts::on_this_machine(file.host) {
		let shown = dir.clone();
		items.push(
			MenuItem::new(stencil_platform::reveal_label())
				.lead(Icon::FolderGo)
				.on_click(move |doc| {
					let shown = shown.clone();
					crate::view::defer(doc, move |app| app.system.reveal_path(shown));
				}),
		);
	}
	let folder = FileRef { host: file.host, path: dir };
	items.push(
		MenuItem::new(stencil_i18n::tr!("files_carly.file_context_menu.reveal_in_files"))
			.lead(Command::RevealActiveFile.icon())
			.on_click(move |doc| {
				let folder = folder.clone();
				crate::view::defer(doc, move |app| crate::view::files::open_dir(app, &folder));
			}),
	);
	items
}

/// Row `label` with icon `icon` running file action `what` on block `id`,
/// with the keys of the command doing the same ([`command_of`]).
pub(super) fn action_item(
	id: u64,
	label: &str,
	icon: stencil_tern_icons::Icon,
	what: FileAction,
) -> MenuItem {
	let row = MenuItem::new(label).lead(icon).on_click(move |doc| {
		crate::view::defer(doc, move |app| action(app, id, what));
	});
	match command_of(what) {
		Some(command) => row.sub(crate::view::menus::keycaps(command)),
		None => row,
	}
}

/// "Open with <title>" rows for `file`, one per plugin block type opening
/// it ([`openers`]).
pub(super) fn opener_items(app: &Tern, file: &FileRef) -> Vec<MenuItem> {
	openers(app, file)
		.into_iter()
		.enumerate()
		.map(|(i, (_, block))| {
			let file = file.clone();
			MenuItem::new(stencil_i18n::tr!(
				"files_carly.file_context_menu.open_with_title",
				title = block.localized_title()
			))
			.on_click(move |doc| {
				let file = file.clone();
				crate::view::defer(doc, move |app| open_with(app, &file, i));
			})
		})
		.collect()
}

/// "Send to Agent…" for `file`: its path lands in an agent's prompt, unsent
/// ([`send::send_file`]); with several agents the picker asks which.
pub(in crate::view) fn send_item(file: &FileRef, icon: bool) -> MenuItem {
	let file = file.clone();
	let item = MenuItem::new(stencil_i18n::tr!("files_carly.file_context_menu.send_to_agent"))
		.on_click(move |doc| {
			let file = file.clone();
			crate::view::defer(doc, move |app| send::send_file(app, file));
		});
	if icon {
		item.lead(stencil_tern_icons::Icon::Send)
	} else {
		item
	}
}

/// What Copy Relative Path copies `file`'s paths relative to: the focused
/// shell's directory, else the file's checkout, else its folder.
pub(super) fn relative_base(app: &Tern, file: &FileRef) -> PathBuf {
	app.session
		.focused()
		.filter(|p| p.file().is_none())
		.map(|p| p.dir.path.clone())
		.or_else(|| crate::gitinfo::root_of(&file.path))
		.unwrap_or_else(|| file.dir())
}

/// The rows of the editor's menu `entries` for block `id`: each runs its
/// [`FileAction`] and shows the keys of the command doing the same
/// ([`command_of`]).
pub(super) fn entry_items(id: u64, entries: Vec<stencil_editor::MenuEntry>) -> Vec<MenuItem> {
	entries
		.into_iter()
		.map(|e| {
			let Some(what) = e.action else {
				return if e.is_separator() {
					MenuItem::separator()
				} else {
					MenuItem::submenu(e.label, entry_items(id, e.sub))
				};
			};
			let mut row = MenuItem::new(e.label)
				.disabled(!e.enabled)
				.on_click(move |doc| {
					crate::view::defer(doc, move |app| action(app, id, what));
				});
			if let Some(command) = command_of(what) {
				row = row.sub(crate::view::menus::keycaps(command));
			}
			if e.radio {
				row.radio(e.checked)
			} else if e.checked {
				row.checked(true)
			} else {
				row
			}
		})
		.collect()
}

/// The command doing what `⋯` menu action `what` does, whose keys its row
/// shows.
pub(super) const fn command_of(what: FileAction) -> Option<crate::view::commands::Command> {
	use crate::view::commands::Command;
	Some(match what {
		FileAction::Save => Command::Save,
		FileAction::SaveAs => Command::SaveAs,
		FileAction::Revert => Command::Revert,
		FileAction::ToggleWrap => Command::ToggleWrap,
		FileAction::Reveal => Command::RevealFile,
		FileAction::OpenOutside => Command::OpenFileOutside,
		FileAction::CopyPath => Command::CopyFilePath,
		FileAction::CopyRelativePath => Command::CopyRelativePath,
		_ => return None,
	})
}

/// The plugin block types that open `file` ("Open with <title>"), as
/// (plugin, block): those of the Ready plugins on its host whose `files`
/// globs match its name. None for a file on a host other than the current
/// space's, where the block would start.
pub(in crate::view) fn openers<'a>(
	app: &'a Tern,
	file: &FileRef,
) -> Vec<(&'a Entry, &'a BlockType)> {
	if file.host != app.session.current_host() {
		return Vec::new();
	}
	let Some(name) = file.path.file_name().map(|n| n.to_string_lossy()) else {
		return Vec::new();
	};
	app.session
		.host(file.host)
		.map_or_default(|h| h.plugins.catalog.openers(&name))
}

/// Opens `file` in its `i`th [`openers`] block type, beside the focused
/// pane in the file's folder (a menu's "Open with <title>").
pub(in crate::view) fn open_with(app: &mut Tern, file: &FileRef, i: usize) {
	let Some((entry, block)) = openers(app, file).into_iter().nth(i) else {
		return;
	};
	let kind = format!("{}.{}", entry.id, block.id);
	let path = file.path.to_string_lossy().into_owned();
	let dir = file.path.parent().map(Path::to_path_buf);
	app.session
		.new_plugin_block(file.host, &kind, vec![path], dir, Where::Beside);
	app.render();
}
