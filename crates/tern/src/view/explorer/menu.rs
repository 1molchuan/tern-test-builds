//! Context menus and toolbar dropdown menus for the Files (Explorer) block.

use std::path::PathBuf;

use stencil_kit::MenuItem;
use stencil_tern_icons::Icon;
use stencil_ui::{Document, NodeId};

use super::{model::EntryItem, ops};
use crate::{
	session::{
		explorer::{GroupBy, SortKey},
		file::Where,
		hosts,
	},
	view::{Tern, menus},
};

/// Shows the context menu for a clicked entry (or current multi-selection).
pub fn show_entry_menu(app: &mut Tern, pane_id: u64, entry: EntryItem, x: f32, y: f32) {
	let host = hosts::host_of(pane_id);
	let local = hosts::on_this_machine(host);
	let selected = ops::selected_paths(app, pane_id);
	let multi = selected.len() > 1;
	let path = entry.path.clone();
	let is_dir = entry.is_dir();
	let is_pinned = app
		.session
		.pane(pane_id)
		.and_then(|p| p.explorer())
		.is_some_and(|b| b.pinned.contains(&path));
	let can_paste = app
		.explorer
		.clipboard
		.as_ref()
		.is_some_and(|c| c.host == host && !c.paths.is_empty());

	let mut items: Vec<MenuItem> = Vec::new();

	if !multi {
		let p = path.clone();
		let e = entry.clone();
		if is_dir {
			items.push(
				MenuItem::new("Open Folder")
					.lead(Icon::FolderOpen)
					.on_click(move |doc: &mut Document| {
						let p = p.clone();
						crate::view::defer(doc, move |app| ops::navigate(app, pane_id, p));
					}),
			);
			let p_tab = path.clone();
			items.push(
				MenuItem::new("Open in New Files Block")
					.lead(Icon::Split)
					.on_click(move |doc: &mut Document| {
						let p_tab = p_tab.clone();
						crate::view::defer(doc, move |app| {
							app.session.new_explorer(host, p_tab, Where::Beside);
							app.render();
						});
					}),
			);
			let p_term = path.clone();
			items.push(
				MenuItem::new("Open Terminal Here")
					.lead(Icon::Terminal)
					.on_click(move |doc: &mut Document| {
						let p_term = p_term.clone();
						crate::view::defer(doc, move |app| {
							ops::open_terminal_here(app, pane_id, p_term);
						});
					}),
			);
			let p_pin = path.clone();
			let pin_label = if is_pinned {
				"Unpin from Sidebar"
			} else {
				"Pin to Sidebar"
			};
			items.push(MenuItem::new(pin_label).lead(Icon::Pin).on_click(
				move |doc: &mut Document| {
					let p_pin = p_pin.clone();
					crate::view::defer(doc, move |app| {
						app.session.update_explorer(pane_id, |b| {
							b.toggle_pin(p_pin);
						});
						app.render();
					});
				},
			));
		} else {
			items.push(MenuItem::new("Open").lead(Icon::Open).keys("⏎").on_click(
				move |doc: &mut Document| {
					let e = e.clone();
					crate::view::defer(doc, move |app| {
						ops::activate_entry(app, pane_id, &e, false);
					});
				},
			));
			let p_beside = path.clone();
			items.push(
				MenuItem::new("Open Beside")
					.lead(Icon::Split)
					.keys("⌥⏎")
					.on_click(move |doc: &mut Document| {
						let p_beside = p_beside.clone();
						crate::view::defer(doc, move |app| {
							ops::open_file(app, host, p_beside, Where::Beside);
						});
					}),
			);
			let p_tab = path.clone();
			items.push(MenuItem::new("Open in New Tab").lead(Icon::Plus).on_click(
				move |doc: &mut Document| {
					let p_tab = p_tab.clone();
					crate::view::defer(doc, move |app| {
						ops::open_file(app, host, p_tab, Where::Tab);
					});
				},
			));
			items.push(
				MenuItem::new("Quick Look")
					.lead(Icon::Eye)
					.keys("Space")
					.on_click(move |doc: &mut Document| {
						crate::view::defer(doc, move |app| super::toggle_quicklook(app, pane_id));
					}),
			);
			if local {
				let p_def = path.clone();
				items.push(
					MenuItem::new("Open in Default App")
						.lead(Icon::ArrowDiag)
						.on_click(move |doc: &mut Document| {
							let p_def = p_def.clone();
							crate::view::defer(doc, move |app| {
								ops::open_in_default_app(app, host, &p_def);
							});
						}),
				);
			}
		}
		items.push(MenuItem::separator());
	}

	items.push(
		MenuItem::new(if multi {
			format!("Copy {} Items", selected.len())
		} else {
			String::from("Copy")
		})
		.lead(Icon::Copy)
		.keys("⌘C")
		.on_click(move |doc: &mut Document| {
			crate::view::defer(doc, move |app| ops::copy_selected(app, pane_id));
		}),
	);
	items.push(
		MenuItem::new(if multi {
			format!("Cut {} Items", selected.len())
		} else {
			String::from("Cut")
		})
		.lead(Icon::Scissors)
		.keys("⌘X")
		.on_click(move |doc: &mut Document| {
			crate::view::defer(doc, move |app| ops::cut_selected(app, pane_id));
		}),
	);
	if is_dir && !multi && can_paste {
		let into = path.clone();
		items.push(
			MenuItem::new("Paste into Folder")
				.lead(Icon::Clipboard)
				.keys("⌘V")
				.on_click(move |doc: &mut Document| {
					let into = into.clone();
					crate::view::defer(doc, move |app| ops::paste_into(app, pane_id, Some(into)));
				}),
		);
	}
	items.push(
		MenuItem::new("Duplicate")
			.lead(Icon::Stack)
			.keys("⌘D")
			.on_click(move |doc: &mut Document| {
				crate::view::defer(doc, move |app| ops::duplicate_selected(app, pane_id));
			}),
	);
	if !multi {
		let p_ren = path.clone();
		items.push(MenuItem::new("Rename").lead(Icon::Pen).keys("F2").on_click(
			move |doc: &mut Document| {
				let p_ren = p_ren.clone();
				crate::view::defer(doc, move |app| ops::start_rename(app, pane_id, Some(p_ren)));
			},
		));
	}

	items.push(MenuItem::separator());
	let cp_paths = if multi {
		selected.clone()
	} else {
		vec![path.clone()]
	};
	items.push(
		MenuItem::new("Copy Path")
			.lead(Icon::Link)
			.on_click(move |doc: &mut Document| {
				let cp_paths = cp_paths.clone();
				crate::view::defer(doc, move |app| {
					ops::copy_paths_to_clipboard(app, pane_id, cp_paths);
				});
			}),
	);
	if local && !multi {
		let p_rev = path.clone();
		items.push(
			MenuItem::new(stencil_platform::reveal_label())
				.lead(Icon::FolderGo)
				.on_click(move |doc: &mut Document| {
					let p_rev = p_rev.clone();
					crate::view::defer(doc, move |app| ops::reveal_in_os(app, host, &p_rev));
				}),
		);
	}

	items.push(MenuItem::separator());
	items.push(
		MenuItem::new(if multi {
			format!("Move {} Items to Trash", selected.len())
		} else {
			String::from("Move to Trash")
		})
		.lead(Icon::Trash)
		.keys("⌘⌫")
		.danger()
		.on_click(move |doc: &mut Document| {
			crate::view::defer(doc, move |app| ops::trash_selected(app, pane_id));
		}),
	);

	menus::open_at(app, x, y, items);
}

/// Shows the context menu when right-clicking empty space in the folder view.
pub fn show_background_menu(app: &mut Tern, pane_id: u64, x: f32, y: f32) {
	let host = hosts::host_of(pane_id);
	let local = hosts::on_this_machine(host);
	let dir = app
		.session
		.pane(pane_id)
		.and_then(|p| p.explorer())
		.map(|b| b.dir.clone())
		.unwrap_or_default();
	let repo = app
		.stage
		.registered::<crate::view::explorer::ExplorerView>(pane_id)
		.and_then(|v| v.backend.repo.clone());
	let can_paste = app
		.explorer
		.clipboard
		.as_ref()
		.is_some_and(|c| c.host == host && !c.paths.is_empty());
	let can_undo = app
		.stage
		.registered::<crate::view::explorer::ExplorerView>(pane_id)
		.is_some_and(|v| v.backend.can_undo());
	let can_redo = app
		.stage
		.registered::<crate::view::explorer::ExplorerView>(pane_id)
		.is_some_and(|v| v.backend.can_redo());

	let mut items: Vec<MenuItem> = vec![
		MenuItem::new("New Folder")
			.lead(Icon::FolderPlus)
			.keys("⇧⌘N")
			.on_click(move |doc: &mut Document| {
				crate::view::defer(doc, move |app| ops::create_new(app, pane_id, true));
			}),
		MenuItem::new("New File")
			.lead(Icon::FilePlus)
			.on_click(move |doc: &mut Document| {
				crate::view::defer(doc, move |app| ops::create_new(app, pane_id, false));
			}),
	];

	if can_paste {
		items.push(MenuItem::separator());
		items.push(
			MenuItem::new("Paste")
				.lead(Icon::Clipboard)
				.keys("⌘V")
				.on_click(move |doc: &mut Document| {
					crate::view::defer(doc, move |app| ops::paste_into(app, pane_id, None));
				}),
		);
	}

	if can_undo || can_redo {
		items.push(MenuItem::separator());
		if can_undo {
			items.push(MenuItem::new("Undo").lead(Icon::Undo).keys("⌘Z").on_click(
				move |doc: &mut Document| {
					crate::view::defer(doc, move |app| ops::undo(app, pane_id));
				},
			));
		}
		if can_redo {
			items.push(MenuItem::new("Redo").lead(Icon::Redo).keys("⇧⌘Z").on_click(
				move |doc: &mut Document| {
					crate::view::defer(doc, move |app| ops::redo(app, pane_id));
				},
			));
		}
	}

	items.push(MenuItem::separator());
	let d_term = dir.clone();
	items.push(
		MenuItem::new("Open Terminal Here")
			.lead(Icon::Terminal)
			.on_click(move |doc: &mut Document| {
				let d_term = d_term.clone();
				crate::view::defer(doc, move |app| {
					ops::open_terminal_here(app, pane_id, d_term);
				});
			}),
	);
	if let Some(repo) = repo {
		items.push(MenuItem::new("Open Git Block").lead(Icon::Branch).on_click(
			move |doc: &mut Document| {
				let repo = repo.clone();
				crate::view::defer(doc, move |app| ops::open_git_block(app, pane_id, repo));
			},
		));
	}
	let d_cp = dir.clone();
	items.push(MenuItem::new("Copy Folder Path").lead(Icon::Link).on_click(
		move |doc: &mut Document| {
			let d_cp = d_cp.clone();
			crate::view::defer(doc, move |app| {
				ops::copy_paths_to_clipboard(app, pane_id, vec![d_cp]);
			});
		},
	));
	if local {
		let d_rev = dir.clone();
		items.push(
			MenuItem::new(stencil_platform::reveal_label())
				.lead(Icon::FolderGo)
				.on_click(move |doc: &mut Document| {
					let d_rev = d_rev.clone();
					crate::view::defer(doc, move |app| ops::reveal_in_os(app, host, &d_rev));
				}),
		);
	}
	items.push(MenuItem::separator());
	items.push(
		MenuItem::new("Refresh")
			.lead(Icon::Refresh)
			.keys("⌘R")
			.on_click(move |doc: &mut Document| {
				crate::view::defer(doc, move |app| {
					if let Some(view) = app
						.stage
						.registered_mut::<crate::view::explorer::ExplorerView>(pane_id)
					{
						view.backend.refresh();
					}
					app.render();
				});
			}),
	);

	menus::open_at(app, x, y, items);
}

/// Shows the Sort & Group dropdown menu anchored below `button`.
pub fn show_sort_menu(app: &mut Tern, pane_id: u64, button: NodeId) {
	let Some(block) = app
		.session
		.pane(pane_id)
		.and_then(|p| p.explorer())
		.cloned()
	else {
		return;
	};
	let mut items: Vec<MenuItem> = Vec::new();
	items.push(MenuItem::section("Sort By"));
	for key in SortKey::ALL {
		let checked = block.sort == key;
		let label = if checked {
			if block.descending {
				format!("{}  ↓", key.label())
			} else {
				format!("{}  ↑", key.label())
			}
		} else {
			key.label().to_owned()
		};
		items.push(
			MenuItem::new(label)
				.radio(checked)
				.on_click(move |doc: &mut Document| {
					crate::view::defer(doc, move |app| {
						app.session.update_explorer(pane_id, |b| b.toggle_sort(key));
						app.render();
					});
				}),
		);
	}

	items.push(MenuItem::separator());
	items.push(
		MenuItem::new("Keep Folders on Top")
			.checked(block.folders_first)
			.on_click(move |doc: &mut Document| {
				crate::view::defer(doc, move |app| {
					app.session
						.update_explorer(pane_id, |b| b.folders_first = !b.folders_first);
					app.render();
				});
			}),
	);
	items.push(
		MenuItem::new("Show Git-Ignored Files")
			.checked(block.show_ignored)
			.on_click(move |doc: &mut Document| {
				crate::view::defer(doc, move |app| {
					app.session
						.update_explorer(pane_id, |b| b.show_ignored = !b.show_ignored);
					app.render();
				});
			}),
	);

	items.push(MenuItem::separator());
	items.push(MenuItem::section("Group By"));
	for group in GroupBy::ALL {
		items.push(
			MenuItem::new(group.label())
				.radio(block.group == group)
				.on_click(move |doc: &mut Document| {
					crate::view::defer(doc, move |app| {
						app.session.update_explorer(pane_id, |b| b.group = group);
						app.render();
					});
				}),
		);
	}

	menus::toggle_below(app, button, items);
}

/// Shows a sidebar destination context menu.
pub fn show_place_menu(
	app: &mut Tern,
	pane_id: u64,
	host: crate::session::hosts::HostId,
	path: PathBuf,
	pinned: bool,
	x: f32,
	y: f32,
) {
	let mut items: Vec<MenuItem> = Vec::new();
	let p_open = path.clone();
	items.push(
		MenuItem::new("Open in New Files Block")
			.lead(Icon::Split)
			.on_click(move |doc: &mut Document| {
				let p_open = p_open.clone();
				crate::view::defer(doc, move |app| {
					app.session.new_explorer(host, p_open, Where::Beside);
					app.render();
				});
			}),
	);
	let p_term = path.clone();
	items.push(
		MenuItem::new("Open Terminal Here")
			.lead(Icon::Terminal)
			.on_click(move |doc: &mut Document| {
				let p_term = p_term.clone();
				crate::view::defer(doc, move |app| {
					ops::open_terminal_here(app, pane_id, p_term);
				});
			}),
	);
	if pinned {
		items.push(MenuItem::separator());
		let p_unpin = path.clone();
		items.push(
			MenuItem::new("Unpin from Favorites")
				.lead(Icon::X)
				.on_click(move |doc: &mut Document| {
					let p_unpin = p_unpin.clone();
					crate::view::defer(doc, move |app| {
						app.session.update_explorer(pane_id, |b| {
							b.toggle_pin(p_unpin);
						});
						app.render();
					});
				}),
		);
	}
	menus::open_at(app, x, y, items);
}
