//! Rendering for all surfaces of the Files (Explorer) block:
//! - Toolbar, interactive breadcrumbs & editable path bar, filter/search
//! - Collapsible Places sidebar (Favorites, Workspace, Volumes, Remote hosts)
//! - List (Details), Grid (Icons + thumbnails), Miller Columns, Gallery
//! - Right Preview & Inspector panel + Full-pane Quick Look overlay
//! - Bottom status bar with item/selection summary and Grid tile size slider

use std::path::{Path, PathBuf};

use stencil_files::model::Load;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, Key, NodeId, PointerButton, ScrollBlock, Ui,
	css::{Length, Property as P},
	ui,
};

use super::{
	model::{
		EntryItem, breadcrumbs, format_mode, format_mtime, format_size, git_badge, group_entries,
		local_volumes, sort_entries, standard_favorites,
	},
	ops,
	thumbs::{ThumbCache, ThumbKey},
};
use crate::{
	session::{
		explorer::{ExplorerBlock, MAX_GRID_SIZE, MIN_GRID_SIZE, SortKey, ViewMode},
		file::{FileRef, Where},
		hosts::{self, HostId},
	},
	view::Tern,
};

/// Maximum entries mounted eagerly in a single render pass to keep huge
/// directories snappy.
const MAX_RENDERED_ITEMS: usize = 1200;

/// Renders the toolbar controls, breadcrumbs / path bar, and active view
/// states.
pub fn sync_toolbar(app: &mut Tern, pane_id: u64, block: &ExplorerBlock) {
	let editing_path = app.stage.explorer(pane_id).is_some_and(|v| v.editing_path);
	let host = hosts::host_of(pane_id);
	let home = hosts::on_this_machine(host).then(crate::session::home_dir);
	let is_pinned = block.pinned.contains(&block.dir);
	let git_branch = app
		.stage
		.explorer(pane_id)
		.and_then(|v| v.backend.git.as_ref())
		.and_then(|g| g.branch.clone())
		.filter(|b| !b.is_empty());

	let Some((
		btn_side,
		btn_back,
		btn_fwd,
		btn_up,
		addr_wrap,
		crumbs_el,
		path_input,
		btn_pin,
		btn_list,
		btn_grid,
		btn_cols,
		btn_gal,
		btn_hidden,
		btn_preview,
		btn_rec,
		filter_count,
		filter_clear,
		filter_text,
		recursive,
	)) = app.stage.explorer(pane_id).map(|v| {
		(
			v.btn_sidebar,
			v.btn_back,
			v.btn_forward,
			v.btn_up,
			v.addr_wrap,
			v.crumbs_el,
			v.path_input,
			v.btn_pin,
			v.btn_list,
			v.btn_grid,
			v.btn_columns,
			v.btn_gallery,
			v.btn_hidden,
			v.btn_preview,
			v.btn_recursive,
			v.filter_count,
			v.filter_clear,
			v.filter.clone(),
			v.recursive_search,
		)
	})
	else {
		return;
	};

	let ui = &mut app.ui;
	ui.toggle_class(btn_side, "on", block.sidebar_open);
	ui.toggle_class(btn_back, "dis", !block.can_back());
	ui.toggle_class(btn_fwd, "dis", !block.can_forward());
	ui.toggle_class(btn_up, "dis", !block.can_up());
	ui.toggle_class(btn_pin, "on", is_pinned);
	ui.toggle_class(btn_list, "on", block.mode == ViewMode::List);
	ui.toggle_class(btn_grid, "on", block.mode == ViewMode::Grid);
	ui.toggle_class(btn_cols, "on", block.mode == ViewMode::Columns);
	ui.toggle_class(btn_gal, "on", block.mode == ViewMode::Gallery);
	ui.toggle_class(btn_hidden, "on", block.show_hidden);
	ui.toggle_class(btn_preview, "on", block.preview_open);
	ui.toggle_class(btn_rec, "on", recursive);
	ui.toggle_class(filter_clear, "off", filter_text.is_empty());
	ui.toggle_class(addr_wrap, "editing", editing_path);

	if editing_path {
		ui.set_input_value(path_input, &block.dir.display().to_string());
	}

	// Rebuild breadcrumbs
	ui.clear_children(crumbs_el);
	if !hosts::on_this_machine(host) {
		let hname = app
			.session
			.host(host)
			.map_or_else(|| String::from("remote"), |h| h.name.clone());
		ui!(&mut app.ui, crumbs_el => <span class="ex-host-chip">{hname}</span>);
	}
	let segs = breadcrumbs(&block.dir, home.as_deref());
	let last = segs.len().saturating_sub(1);
	for (i, seg) in segs.into_iter().enumerate() {
		if i > 0 {
			let sep =
				ui!(&mut app.ui, crumbs_el => <span class="ex-crumb-sep" aria-hidden="true"/>).root;
			Component::<Tern>::mount(Icon::ChevR, &mut app.ui, sep);
		}
		let path = seg.path;
		let is_cur = i == last;
		let cls = if is_cur { "ex-crumb cur" } else { "ex-crumb" };
		let tip = path.display().to_string();
		ui!(&mut app.ui, crumbs_el =>
			<button class={cls} type="button" title={tip}
				on:click={move |app: &mut Tern, ev: &mut Event| {
					ev.stop();
					ops::navigate(app, pane_id, path.clone());
				}}>{seg.label}</button>
		);
	}
	if let Some(branch) = git_branch {
		let badge = ui!(&mut app.ui, crumbs_el =>
			<span class="ex-git-pill" title="Git branch">
				<span ref=ico class="ex-git-ico" aria-hidden="true"/>
				<span>{branch}</span>
			</span>
		);
		Component::<Tern>::mount(Icon::Branch, &mut app.ui, badge.ico);
	}

	// Filter count pill
	if filter_text.is_empty() {
		app.ui.set_text(filter_count, "");
		app.ui.add_class(filter_count, "off");
	} else {
		let n = app.stage.explorer(pane_id).map_or(0, |v| {
			if v.recursive_search {
				v.backend.search.total as usize
			} else {
				v.visible.len()
			}
		});
		app.ui.set_text(filter_count, &format!("{n}"));
		app.ui.remove_class(filter_count, "off");
	}
}

/// Renders the collapsible Places sidebar (Favorites, Workspace, Volumes,
/// Remote hosts).
pub fn sync_sidebar(app: &mut Tern, pane_id: u64, block: &ExplorerBlock) {
	let Some((side_el, side_list, grip_l)) = app
		.stage
		.explorer(pane_id)
		.map(|v| (v.sidebar_el, v.sidebar_list, v.grip_left))
	else {
		return;
	};
	app.ui.toggle_class(side_el, "off", !block.sidebar_open);
	app.ui.toggle_class(grip_l, "off", !block.sidebar_open);
	if !block.sidebar_open {
		return;
	}
	app.ui
		.style(side_el)
		.set(P::Width, Length::Px(f32::from(block.sidebar_width)));

	let host = hosts::host_of(pane_id);
	let repo = app
		.stage
		.explorer(pane_id)
		.and_then(|v| v.backend.repo.clone());

	// Collect unique open tab directories on this host for Workspace section.
	let mut workspace_dirs: Vec<PathBuf> = Vec::new();
	if let Some(r) = repo.clone() {
		workspace_dirs.push(r);
	}
	for p in &app.session.panes {
		if hosts::host_of(p.id) != host || p.id == pane_id {
			continue;
		}
		let d = &p.dir.path;
		if !d.as_os_str().is_empty() && !workspace_dirs.contains(d) {
			workspace_dirs.push(d.clone());
			if workspace_dirs.len() >= 6 {
				break;
			}
		}
	}

	let favorites = standard_favorites(host, &block.pinned);
	let volumes = local_volumes(host);
	let remote_hosts: Vec<(HostId, String)> = app
		.session
		.hosts()
		.iter()
		.filter(|h| !h.is_local() && h.id != host)
		.map(|h| (h.id, h.name.clone()))
		.collect();

	let current_dir = block.dir.clone();
	app.ui.clear_children(side_list);

	// Section: Favorites
	render_sidebar_section(app, pane_id, side_list, "Favorites", &favorites, &current_dir);

	// Section: Workspace
	if !workspace_dirs.is_empty() {
		let ws_items: Vec<super::model::PlaceItem> = workspace_dirs
			.into_iter()
			.map(|p| {
				let is_repo = repo.as_ref() == Some(&p);
				let label = p
					.file_name()
					.and_then(|n| n.to_str())
					.filter(|s| !s.is_empty())
					.map_or_else(|| p.display().to_string(), str::to_owned);
				super::model::PlaceItem {
					label,
					path: p,
					host,
					icon: if is_repo { Icon::Branch } else { Icon::Folder },
					pinned: false,
				}
			})
			.collect();
		render_sidebar_section(app, pane_id, side_list, "Workspace", &ws_items, &current_dir);
	}

	// Section: Locations (Volumes + Remote Hosts)
	if !volumes.is_empty() || !remote_hosts.is_empty() {
		let sec = ui!(&mut app.ui, side_list =>
			<div class="ex-side-sec">
				<div class="ex-side-head">"Locations"</div>
				<div ref=items class="ex-side-items"/>
			</div>
		);
		for place in &volumes {
			render_place_row(app, pane_id, sec.items, place, place.path == current_dir);
		}
		for (rh_id, rh_name) in remote_hosts {
			let row = ui!(&mut app.ui, sec.items =>
				<button class="ex-side-row" type="button" title={format!("Open remote host {rh_name}")}
					on:click={move |app: &mut Tern, _| {
						app.session.new_explorer(rh_id, PathBuf::from("~"), Where::Beside);
						app.render();
					}}>
					<span ref=ico class="ex-side-ico" aria-hidden="true"/>
					<span class="ex-side-lbl">{rh_name}</span>
				</button>
			);
			Component::<Tern>::mount(Icon::Server, &mut app.ui, row.ico);
		}
	}
}

fn render_sidebar_section(
	app: &mut Tern,
	pane_id: u64,
	parent: NodeId,
	title: &str,
	items: &[super::model::PlaceItem],
	current_dir: &Path,
) {
	if items.is_empty() {
		return;
	}
	let sec = ui!(&mut app.ui, parent =>
		<div class="ex-side-sec">
			<div class="ex-side-head">{title}</div>
			<div ref=list class="ex-side-items"/>
		</div>
	);
	for place in items {
		render_place_row(app, pane_id, sec.list, place, place.path == current_dir);
	}
}

fn render_place_row(
	app: &mut Tern,
	pane_id: u64,
	parent: NodeId,
	place: &super::model::PlaceItem,
	active: bool,
) {
	let path = place.path.clone();
	let path_ctx = place.path.clone();
	let host = place.host;
	let pinned = place.pinned;
	let cls = if active {
		"ex-side-row on"
	} else {
		"ex-side-row"
	};
	let tip = place.path.display().to_string();
	let row = ui!(&mut app.ui, parent =>
		<button class={cls} type="button" title={tip}
			on:click={move |app: &mut Tern, _| {
				ops::navigate(app, pane_id, path.clone());
			}}
			on:pointerdown={move |app: &mut Tern, ev: &mut Event| {
				if ev.button == PointerButton::Secondary {
					ev.stop();
					super::menu::show_place_menu(app, pane_id, host, path_ctx.clone(), pinned, ev.x, ev.y);
				}
			}}>
			<span ref=ico class="ex-side-ico" aria-hidden="true"/>
			<span class="ex-side-lbl">{place.label.clone()}</span>
		</button>
	);
	Component::<Tern>::mount(place.icon, &mut app.ui, row.ico);
}

/// Renders the main stage for the active view mode (or recursive search
/// results), the Inspector/Preview panel, the Full-pane Quick Look overlay, and
/// the Status bar.
pub fn sync_stage(app: &mut Tern, pane_id: u64, block: &ExplorerBlock) {
	let now_secs = jiff::Timestamp::now().as_second();
	let host = hosts::host_of(pane_id);
	let cut_paths: Vec<PathBuf> = app
		.explorer
		.clipboard
		.as_ref()
		.filter(|c| c.cut && c.host == host)
		.map(|c| c.paths.clone())
		.unwrap_or_default();

	// 1. Recompute visible entries for the current directory (or recursive
	//    search)
	let (load, err, entries, recursive_active) = {
		let Some(view) = app.stage.explorer_mut(pane_id) else {
			return;
		};
		let rec = view.recursive_search && !view.filter.is_empty();
		if rec {
			let root = view.backend.root.clone();
			let items: Vec<EntryItem> = view
				.backend
				.search
				.matches
				.iter()
				.take(MAX_RENDERED_ITEMS)
				.map(|m| {
					let full = stencil_files::proto::join(&root, &m.path);
					let raw_name = m
						.path
						.rsplit(|&b| b == b'/')
						.next()
						.unwrap_or(&m.path)
						.to_vec();
					let name = String::from_utf8_lossy(&raw_name).into_owned();
					let kind = if m.dir {
						stencil_files::listing::Kind::Dir
					} else {
						stencil_files::listing::Kind::File
					};
					let (kind_label, kind_group, file_type) =
						super::model::classify_kind(&raw_name, kind, false);
					let icon = super::model::entry_icon(&name, m.dir, false);
					EntryItem {
						path: full,
						rel: m.path.clone(),
						name,
						raw: raw_name,
						kind,
						flags: stencil_files::listing::Flags::default(),
						size: 0,
						mtime: 0,
						mode: 0,
						status: stencil_files::status::Status::Clean,
						has_meta: false,
						kind_label,
						kind_group,
						file_type,
						icon,
					}
				})
				.collect();
			let l = if view.backend.search.answered {
				Load::Loaded
			} else {
				Load::Loading
			};
			view.visible = items.clone();
			(l, None, items, true)
		} else {
			let (load, err, mut items) = view
				.backend
				.current_entries(block.show_hidden, block.show_ignored);
			if !view.filter.is_empty() {
				let needle = view.filter.to_ascii_lowercase();
				items.retain(|e| {
					e.name.to_ascii_lowercase().contains(&needle)
						|| e.kind_label.to_ascii_lowercase().contains(&needle)
				});
			}
			sort_entries(&mut items, block.sort, block.descending, block.folders_first);
			view.visible = items.clone();
			// Apply pending selection / pending rename once the new item lands.
			if let Some(target) = view.pending_select.clone()
				&& let Some(pos) = view.visible.iter().position(|e| e.path == target)
			{
				view.pending_select = None;
				view.selected.clear();
				view.selected.insert(target.clone());
				view.cursor = Some(pos);
				view.anchor = Some(pos);
				view.scroll_cursor_into_view = true;
			}
			if let Some(ren_target) = view.pending_rename.clone()
				&& view.visible.iter().any(|e| e.path == ren_target)
			{
				view.pending_rename = None;
				view.renaming = Some(ren_target);
				view.rename_needs_focus = true;
			}
			// Keep cursor within bounds.
			if let Some(cur) = view.cursor {
				if view.visible.is_empty() {
					view.cursor = None;
				} else if cur >= view.visible.len() {
					view.cursor = Some(view.visible.len() - 1);
				}
			} else if block.mode == ViewMode::Gallery && !view.visible.is_empty() {
				// Gallery always highlights an item to preview!
				view.cursor = Some(0);
				view.selected.insert(view.visible[0].path.clone());
			}
			(load, err, items, false)
		}
	};

	let Some((
		root_el,
		stage_el,
		insp_el,
		insp_head,
		insp_pv_slot,
		insp_meta,
		grip_r,
		ql_overlay,
		ql_head,
		ql_slot,
		foot_left,
		foot_right,
		ql_open,
		renaming,
		cursor_idx,
		scroll_cursor,
	)) = app.stage.explorer_mut(pane_id).map(|v| {
		let scroll_cursor = std::mem::take(&mut v.scroll_cursor_into_view);
		(
			v.root,
			v.stage_el,
			v.inspector_el,
			v.inspector_head,
			v.inspector_pv_slot,
			v.inspector_meta,
			v.grip_right,
			v.ql_overlay,
			v.ql_head,
			v.ql_slot,
			v.foot_left,
			v.foot_right,
			v.quicklook_open,
			v.renaming.clone(),
			v.cursor,
			scroll_cursor,
		)
	})
	else {
		return;
	};

	// Update mode class on root
	for m in ViewMode::ALL {
		app.ui
			.toggle_class(root_el, &format!("mode-{}", m.code()), block.mode == m);
	}
	app.ui.toggle_class(root_el, "ql-open", ql_open);

	// 2. Render center stage according to view mode
	app.ui.clear_children(stage_el);
	let mut cursor_node: Option<NodeId> = None;
	let mut rename_input_node: Option<NodeId> = None;
	let mut col_preview_slot: Option<NodeId> = None;
	let mut gal_preview_slot: Option<NodeId> = None;

	if let Some(err_msg) = err {
		render_state_card(app, stage_el, Icon::Warn, "Cannot open folder", &err_msg);
	} else if load == Load::Loading && entries.is_empty() {
		render_loading_skeleton(app, stage_el);
	} else if entries.is_empty() && block.mode != ViewMode::Columns {
		let (title, detail) = if recursive_active {
			("No matching files", "Try a shorter search query or clear the filter.")
		} else if app
			.stage
			.explorer(pane_id)
			.is_some_and(|v| !v.filter.is_empty())
		{
			("No matching items", "Nothing in this folder matches your filter.")
		} else {
			("This folder is empty", "Create a new folder or file from the toolbar or context menu.")
		};
		render_state_card(app, stage_el, Icon::Folder, title, detail);
	} else if recursive_active {
		let (c, _) = render_list_view(
			app,
			pane_id,
			stage_el,
			block,
			&entries,
			&cut_paths,
			renaming.as_deref(),
			now_secs,
			true,
		);
		cursor_node = c;
	} else {
		match block.mode {
			ViewMode::List => {
				let (c, r) = render_list_view(
					app,
					pane_id,
					stage_el,
					block,
					&entries,
					&cut_paths,
					renaming.as_deref(),
					now_secs,
					false,
				);
				cursor_node = c;
				rename_input_node = r;
			},
			ViewMode::Grid => {
				let (c, r) = render_grid_view(
					app,
					pane_id,
					stage_el,
					block,
					&entries,
					&cut_paths,
					renaming.as_deref(),
					now_secs,
				);
				cursor_node = c;
				rename_input_node = r;
			},
			ViewMode::Columns => {
				let (c, pv_slot) =
					render_columns_view(app, pane_id, stage_el, block, &cut_paths, now_secs);
				cursor_node = c;
				col_preview_slot = Some(pv_slot);
			},
			ViewMode::Gallery => {
				let (c, pv_slot) =
					render_gallery_view(app, pane_id, stage_el, &entries, &cut_paths, now_secs);
				cursor_node = c;
				gal_preview_slot = Some(pv_slot);
			},
		}
	}

	if scroll_cursor && let Some(node) = cursor_node {
		app.ui.scroll_into_view(node, ScrollBlock::Nearest);
	}
	if let Some(ren_node) = rename_input_node {
		let needs_focus = app
			.stage
			.explorer_mut(pane_id)
			.is_some_and(|v| std::mem::take(&mut v.rename_needs_focus));
		if needs_focus {
			app.ui.focus(ren_node);
		}
	}

	// 3. Determine selected entry / selection summary and update live preview
	let (primary_entry, selected_entries) = app
		.stage
		.explorer(pane_id)
		.map(|v| {
			let primary = v.primary_selected().cloned();
			let sel: Vec<EntryItem> = v
				.visible
				.iter()
				.filter(|e| v.selected.contains(&e.path))
				.cloned()
				.collect();
			(primary, sel)
		})
		.unwrap_or((None, Vec::new()));

	// Show or hide the right Inspector pane (only in List & Grid modes)
	let show_right_insp =
		block.preview_open && matches!(block.mode, ViewMode::List | ViewMode::Grid);
	app.ui.toggle_class(insp_el, "off", !show_right_insp);
	app.ui.toggle_class(grip_r, "off", !show_right_insp);
	if show_right_insp {
		app.ui
			.style(insp_el)
			.set(P::Width, Length::Px(f32::from(block.preview_width)));
	}

	// Choose which slot hosts the single live `EmbeddedPreview` (`FileView`)
	let preview_file: Option<EntryItem> = primary_entry
		.as_ref()
		.filter(|e| !e.is_dir() && selected_entries.len() <= 1)
		.cloned();

	app.ui.toggle_class(ql_overlay, "off", !ql_open);

	let active_preview_slot = if ql_open {
		render_quicklook_header(
			app,
			pane_id,
			ql_head,
			primary_entry.as_ref(),
			cursor_idx,
			entries.len(),
		);
		Some(ql_slot)
	} else if let Some(slot) = gal_preview_slot {
		Some(slot)
	} else if let Some(slot) = col_preview_slot {
		Some(slot)
	} else if show_right_insp {
		Some(insp_pv_slot)
	} else {
		None
	};

	if let (Some(slot), Some(entry)) = (active_preview_slot, preview_file.as_ref()) {
		if let Some(view) = app.stage.explorer(pane_id) {
			view.preview.attach_to(&mut app.ui, slot);
		}
		app.ui.remove_class(slot, "off");
		let fref = FileRef { host, path: entry.path.clone() };
		super::preview::show_file(app, pane_id, &fref);
	} else {
		if let Some(view) = app.stage.explorer_mut(pane_id) {
			view.preview.clear(&mut app.ui);
		}
		if let Some(slot) = active_preview_slot {
			app.ui.add_class(slot, "off");
		}
	}

	// Render right inspector header & metadata when open
	if show_right_insp {
		render_inspector_panel(
			app,
			pane_id,
			block,
			insp_head,
			insp_meta,
			primary_entry.as_ref(),
			&selected_entries,
			&entries,
			now_secs,
		);
	}

	// 4. Render status bar footer
	render_status_bar(app, pane_id, block, foot_left, foot_right, &entries, &selected_entries);
}

#[allow(clippy::too_many_arguments)]
fn render_list_view(
	app: &mut Tern,
	pane_id: u64,
	parent: NodeId,
	block: &ExplorerBlock,
	entries: &[EntryItem],
	cut_paths: &[PathBuf],
	renaming: Option<&Path>,
	now_secs: i64,
	show_rel_path: bool,
) -> (Option<NodeId>, Option<NodeId>) {
	let wrap = ui!(&mut app.ui, parent =>
		<div class="ex-list-wrap">
			<div ref=head class="ex-cols-head" role="row"/>
			<div ref=body class="ex-list-body" role="listbox"
				on:pointerdown={move |app: &mut Tern, ev: &mut Event| {
					if ev.button == PointerButton::Secondary {
						ev.stop();
						super::menu::show_background_menu(app, pane_id, ev.x, ev.y);
					}
				}}/>
		</div>
	);

	// Sortable column headers
	let cols = [
		(SortKey::Name, "Name", "ex-ch ex-ch-name"),
		(SortKey::Modified, "Date Modified", "ex-ch ex-ch-date"),
		(SortKey::Size, "Size", "ex-ch ex-ch-size"),
		(SortKey::Kind, "Kind", "ex-ch ex-ch-kind"),
	];
	for (key, label, cls) in cols {
		let active = block.sort == key;
		let full_cls = if active {
			format!("{cls} on")
		} else {
			cls.to_owned()
		};
		let arrow = if active {
			if block.descending { " ↓" } else { " ↑" }
		} else {
			""
		};
		ui!(&mut app.ui, wrap.head =>
			<button class={full_cls.as_str()} type="button"
				on:click={move |app: &mut Tern, _| {
					app.session.update_explorer(pane_id, |b| b.toggle_sort(key));
					app.render();
				}}>{format!("{label}{arrow}")}</button>
		);
	}

	let groups = if show_rel_path {
		vec![super::model::EntryGroup {
			title:   String::new(),
			indices: (0..entries.len()).collect(),
		}]
	} else {
		group_entries(entries, block.group, now_secs)
	};

	let mut cursor_node = None;
	let mut rename_node = None;
	let mut rendered = 0usize;

	let (selected_set, cursor_idx) = app
		.stage
		.explorer(pane_id)
		.map(|v| (v.selected.clone(), v.cursor))
		.unwrap_or_default();

	for group in groups {
		if !group.title.is_empty() {
			let count = group.indices.len();
			ui!(&mut app.ui, wrap.body =>
				<div class="ex-group-head">
					<span class="ex-group-lbl">{group.title}</span>
					<span class="ex-group-cnt">{format!("{count}")}</span>
				</div>
			);
		}
		for idx in group.indices {
			if rendered >= MAX_RENDERED_ITEMS {
				break;
			}
			rendered += 1;
			let entry = &entries[idx];
			let is_sel = selected_set.contains(&entry.path);
			let is_cur = cursor_idx == Some(idx);
			let is_cut = cut_paths.contains(&entry.path);
			let is_ren = renaming == Some(entry.path.as_path());

			let mut cls = String::from("ex-row");
			if is_sel {
				cls.push_str(" sel");
			}
			if is_cur {
				cls.push_str(" cur");
			}
			if is_cut {
				cls.push_str(" cut");
			}
			if entry.is_ignored() {
				cls.push_str(" ign");
			}
			if entry.is_hidden() {
				cls.push_str(" hid");
			}

			let entry_click = entry.clone();
			let entry_ctx = entry.clone();
			let date_str = format_mtime(entry.mtime, entry.has_meta, now_secs);
			let size_str = if entry.is_dir() || !entry.has_meta {
				String::from("—")
			} else {
				format_size(entry.size)
			};
			let kind_str = entry.kind_label.to_owned();
			let badge = git_badge(entry.status);

			let row = ui!(&mut app.ui, wrap.body =>
				<div class={cls.as_str()} role="option" aria-selected={if is_sel { "true" } else { "false" }}
					on:pointerdown={move |app: &mut Tern, ev: &mut Event| {
						ev.stop();
						if ev.button == PointerButton::Secondary {
							select_on_context(app, pane_id, idx, &entry_ctx.path);
							super::menu::show_entry_menu(app, pane_id, entry_ctx.clone(), ev.x, ev.y);
							return;
						}
						if ev.button != PointerButton::Primary {
							return;
						}
						if ev.clicks >= 2 {
							ops::activate_entry(app, pane_id, &entry_click, ev.mods.alt);
						} else {
							select_index(app, pane_id, idx, ev.mods.primary, ev.mods.shift);
						}
					}}>
					<div ref=name_col class="ex-c-name">
						<span ref=ico class="ex-row-ico" aria-hidden="true"/>
					</div>
					<div class="ex-c-date">{date_str}</div>
					<div class="ex-c-size">{size_str}</div>
					<div class="ex-c-kind">{kind_str}</div>
				</div>
			);
			Component::<Tern>::mount(entry.icon, &mut app.ui, row.ico);

			if is_ren {
				let ren = mount_rename_input(app, pane_id, row.name_col, &entry.path, &entry.name);
				rename_node = Some(ren);
			} else {
				if show_rel_path {
					let rel_str = String::from_utf8_lossy(&entry.rel).into_owned();
					if let Some((dir_part, leaf)) = rel_str.rsplit_once('/') {
						ui!(&mut app.ui, row.name_col =>
							<span class="ex-row-name"><span class="ex-rel-dir">{format!("{dir_part}/")}</span>{leaf.to_owned()}</span>
						);
					} else {
						ui!(&mut app.ui, row.name_col => <span class="ex-row-name">{entry.name.clone()}</span>);
					}
				} else {
					ui!(&mut app.ui, row.name_col => <span class="ex-row-name">{entry.name.clone()}</span>);
				}
				if entry.is_link() {
					ui!(&mut app.ui, row.name_col => <span class="ex-link-tag" title="Symbolic link">"↗"</span>);
				}
				if let Some((letter, tone)) = badge {
					let bcls = format!("ex-git-b {tone}");
					ui!(&mut app.ui, row.name_col => <span class={bcls.as_str()}>{letter}</span>);
				}
			}

			if is_cur {
				cursor_node = Some(row.root);
			}
		}
	}

	(cursor_node, rename_node)
}

#[allow(clippy::too_many_arguments)]
fn render_grid_view(
	app: &mut Tern,
	pane_id: u64,
	parent: NodeId,
	block: &ExplorerBlock,
	entries: &[EntryItem],
	cut_paths: &[PathBuf],
	renaming: Option<&Path>,
	now_secs: i64,
) -> (Option<NodeId>, Option<NodeId>) {
	let host = hosts::host_of(pane_id);
	let scroll = ui!(&mut app.ui, parent =>
		<div class="ex-grid-scroll"
			on:pointerdown={move |app: &mut Tern, ev: &mut Event| {
				if ev.button == PointerButton::Secondary {
					ev.stop();
					super::menu::show_background_menu(app, pane_id, ev.x, ev.y);
				}
			}}/>
	)
	.root;
	app.ui
		.set_attr(scroll, "style", format!("--ex-tile:{}px", block.grid_size));

	let groups = group_entries(entries, block.group, now_secs);
	let (selected_set, cursor_idx) = app
		.stage
		.explorer(pane_id)
		.map(|v| (v.selected.clone(), v.cursor))
		.unwrap_or_default();

	let mut cursor_node = None;
	let mut rename_node = None;
	let mut rendered = 0usize;

	for group in groups {
		if !group.title.is_empty() {
			let count = group.indices.len();
			ui!(&mut app.ui, scroll =>
				<div class="ex-group-head">
					<span class="ex-group-lbl">{group.title}</span>
					<span class="ex-group-cnt">{format!("{count}")}</span>
				</div>
			);
		}
		let grid = ui!(&mut app.ui, scroll => <div class="ex-grid"/>).root;
		for idx in group.indices {
			if rendered >= MAX_RENDERED_ITEMS {
				break;
			}
			rendered += 1;
			let entry = &entries[idx];
			let is_sel = selected_set.contains(&entry.path);
			let is_cur = cursor_idx == Some(idx);
			let is_cut = cut_paths.contains(&entry.path);
			let is_ren = renaming == Some(entry.path.as_path());

			let mut cls = String::from("ex-tile");
			if is_sel {
				cls.push_str(" sel");
			}
			if is_cur {
				cls.push_str(" cur");
			}
			if is_cut {
				cls.push_str(" cut");
			}
			if entry.is_ignored() {
				cls.push_str(" ign");
			}
			if entry.is_hidden() {
				cls.push_str(" hid");
			}

			let entry_click = entry.clone();
			let entry_ctx = entry.clone();
			let sub = if entry.is_dir() {
				String::from("Folder")
			} else if entry.has_meta {
				format_size(entry.size)
			} else {
				entry.kind_label.to_owned()
			};

			let tile = ui!(&mut app.ui, grid =>
				<div class={cls.as_str()} title={entry.name.clone()}
					on:pointerdown={move |app: &mut Tern, ev: &mut Event| {
						ev.stop();
						if ev.button == PointerButton::Secondary {
							select_on_context(app, pane_id, idx, &entry_ctx.path);
							super::menu::show_entry_menu(app, pane_id, entry_ctx.clone(), ev.x, ev.y);
							return;
						}
						if ev.button != PointerButton::Primary {
							return;
						}
						if ev.clicks >= 2 {
							ops::activate_entry(app, pane_id, &entry_click, ev.mods.alt);
						} else {
							select_index(app, pane_id, idx, ev.mods.primary, ev.mods.shift);
						}
					}}>
					<div ref=art class="ex-tile-art">
						<span ref=ico class="ex-tile-ico" aria-hidden="true"/>
					</div>
					<div ref=lbl class="ex-tile-lbl"/>
					<div class="ex-tile-sub">{sub}</div>
				</div>
			);
			Component::<Tern>::mount(entry.icon, &mut app.ui, tile.ico);

			if entry.is_thumbnailable() {
				let key =
					ThumbKey { host, path: entry.path.clone(), mtime: entry.mtime, size: entry.size };
				let thumb_node = ui!(&mut app.ui, tile.art => <div class="ex-thumb"/>).root;
				ThumbCache::request(app, pane_id, key, thumb_node, false);
			}
			if let Some((letter, tone)) = git_badge(entry.status) {
				let gcls = format!("ex-tile-git {tone}");
				ui!(&mut app.ui, tile.art => <span class={gcls.as_str()}>{letter}</span>);
			}

			if is_ren {
				let ren = mount_rename_input(app, pane_id, tile.lbl, &entry.path, &entry.name);
				rename_node = Some(ren);
			} else {
				ui!(&mut app.ui, tile.lbl => <span class="ex-tile-name">{entry.name.clone()}</span>);
			}

			if is_cur {
				cursor_node = Some(tile.root);
			}
		}
	}

	(cursor_node, rename_node)
}

fn render_columns_view(
	app: &mut Tern,
	pane_id: u64,
	parent: NodeId,
	block: &ExplorerBlock,
	cut_paths: &[PathBuf],
	now_secs: i64,
) -> (Option<NodeId>, NodeId) {
	let cols_wrap = ui!(&mut app.ui, parent => <div class="ex-columns"/>).root;

	let (chain, selected_set, cursor_idx, primary) = app
		.stage
		.explorer(pane_id)
		.map(|v| {
			(v.backend.column_chain(), v.selected.clone(), v.cursor, v.primary_selected().cloned())
		})
		.unwrap_or_default();

	let last_col = chain.len().saturating_sub(1);
	let mut cursor_node = None;

	for (col_idx, (_col_dir, rel, active_child)) in chain.into_iter().enumerate() {
		let is_last = col_idx == last_col;
		let (_, _, mut items) = app
			.stage
			.explorer(pane_id)
			.map(|v| {
				v.backend
					.entries_in(&rel, block.show_hidden, block.show_ignored)
			})
			.unwrap_or((Load::Unloaded, None, Vec::new()));
		sort_entries(&mut items, block.sort, block.descending, block.folders_first);

		let col_el = ui!(&mut app.ui, cols_wrap => <div class="ex-col"/>).root;
		for (row_idx, entry) in items.into_iter().take(MAX_RENDERED_ITEMS).enumerate() {
			let is_anc = active_child
				.as_ref()
				.is_some_and(|ac| ac.as_slice() == entry.raw.as_slice());
			let is_sel = is_last && selected_set.contains(&entry.path);
			let is_cur = is_last && cursor_idx == Some(row_idx);
			let is_cut = cut_paths.contains(&entry.path);

			let mut cls = String::from("ex-col-row");
			if is_sel {
				cls.push_str(" sel");
			} else if is_anc {
				cls.push_str(" anc");
			}
			if is_cur {
				cls.push_str(" cur");
			}
			if is_cut {
				cls.push_str(" cut");
			}
			if entry.is_ignored() {
				cls.push_str(" ign");
			}

			let entry_click = entry.clone();
			let entry_ctx = entry.clone();
			let row = ui!(&mut app.ui, col_el =>
				<div class={cls.as_str()}
					on:pointerdown={move |app: &mut Tern, ev: &mut Event| {
						ev.stop();
						if ev.button == PointerButton::Secondary {
							if is_last {
								select_on_context(app, pane_id, row_idx, &entry_ctx.path);
							}
							super::menu::show_entry_menu(app, pane_id, entry_ctx.clone(), ev.x, ev.y);
							return;
						}
						if ev.button != PointerButton::Primary {
							return;
						}
						if entry_click.is_dir() {
							ops::navigate(app, pane_id, entry_click.path.clone());
						} else if !is_last {
							// Clicking a file in an ancestor column navigates to its parent and selects it.
							if let Some(parent_dir) = entry_click.path.parent().map(PathBuf::from) {
								if let Some(v) = app.stage.explorer_mut(pane_id) {
									v.pending_select = Some(entry_click.path.clone());
								}
								ops::navigate(app, pane_id, parent_dir);
							}
						} else if ev.clicks >= 2 {
							ops::activate_entry(app, pane_id, &entry_click, ev.mods.alt);
						} else {
							select_index(app, pane_id, row_idx, ev.mods.primary, ev.mods.shift);
						}
					}}>
					<span ref=ico class="ex-row-ico" aria-hidden="true"/>
					<span class="ex-col-name">{entry.name.clone()}</span>
				</div>
			);
			Component::<Tern>::mount(entry.icon, &mut app.ui, row.ico);
			if entry.is_dir() {
				let chev =
					ui!(&mut app.ui, row.root => <span class="ex-col-chev" aria-hidden="true"/>).root;
				Component::<Tern>::mount(Icon::ChevR, &mut app.ui, chev);
			} else if let Some((letter, tone)) = git_badge(entry.status) {
				let bcls = format!("ex-git-b {tone}");
				ui!(&mut app.ui, row.root => <span class={bcls.as_str()}>{letter}</span>);
			}
			if is_cur {
				cursor_node = Some(row.root);
			}
		}
	}

	// Rightmost Miller preview column
	let pv_col = ui!(&mut app.ui, cols_wrap =>
		<div class="ex-col-pv">
			<div ref=pv_slot class="ex-col-pv-view"/>
			<div ref=pv_meta class="ex-col-pv-meta"/>
		</div>
	);
	if let Some(entry) = primary.as_ref() {
		let size_str = if entry.is_dir() || !entry.has_meta {
			String::from("—")
		} else {
			format_size(entry.size)
		};
		let mtime_str = format_mtime(entry.mtime, entry.has_meta, now_secs);
		let entry_open = entry.clone();
		ui!(&mut app.ui, pv_col.pv_meta => <div class="ex-meta-title">{entry.name.clone()}</div>);
		ui!(&mut app.ui, pv_col.pv_meta => <div class="ex-meta-sub">{format!("{} · {} · {}", entry.kind_label, size_str, mtime_str)}</div>);
		ui!(&mut app.ui, pv_col.pv_meta =>
			<div class="ex-meta-actions">
				<button class="btn sm accent" type="button"
					on:click={move |app: &mut Tern, ev: &mut Event| {
						ops::activate_entry(app, pane_id, &entry_open, ev.mods.alt);
					}}>{if entry.is_dir() { "Open Folder" } else { "Open" }}</button>
			</div>
		);
	} else {
		ui!(&mut app.ui, pv_col.pv_meta =>
			<div class="ex-meta-sub">"Select a file to preview"</div>
		);
	}

	(cursor_node, pv_col.pv_slot)
}

fn render_gallery_view(
	app: &mut Tern,
	pane_id: u64,
	parent: NodeId,
	entries: &[EntryItem],
	cut_paths: &[PathBuf],
	now_secs: i64,
) -> (Option<NodeId>, NodeId) {
	let host = hosts::host_of(pane_id);
	let (selected_set, cursor_idx, primary) = app
		.stage
		.explorer(pane_id)
		.map(|v| (v.selected.clone(), v.cursor, v.primary_selected().cloned()))
		.unwrap_or_default();

	let gal = ui!(&mut app.ui, parent =>
		<div class="ex-gal">
			<div ref=head class="ex-gal-head"/>
			<div ref=stage class="ex-gal-stage"/>
			<div ref=strip class="ex-gal-strip"/>
		</div>
	);

	// Gallery header for active item
	if let Some(entry) = primary.as_ref() {
		let size_str = if entry.is_dir() || !entry.has_meta {
			String::from("Folder")
		} else {
			format_size(entry.size)
		};
		let mtime_str = format_mtime(entry.mtime, entry.has_meta, now_secs);
		let e_open = entry.clone();
		let e_beside = entry.clone();
		let ico = ui!(&mut app.ui, gal.head => <span class="ex-row-ico" aria-hidden="true"/>).root;
		ui!(&mut app.ui, gal.head => <span class="ex-gal-name">{entry.name.clone()}</span>);
		ui!(&mut app.ui, gal.head => <span class="ex-gal-meta">{format!("{} · {} · {}", entry.kind_label, size_str, mtime_str)}</span>);
		ui!(&mut app.ui, gal.head => <span class="ex-spacer"/>);
		ui!(&mut app.ui, gal.head =>
			<button class="btn sm" type="button" title="Full-pane preview (Space)"
				on:click={move |app: &mut Tern, _| super::toggle_quicklook(app, pane_id)}>"Expand"</button>
		);
		ui!(&mut app.ui, gal.head =>
			<button class="btn sm" type="button" title="Open beside"
				on:click={move |app: &mut Tern, _| ops::activate_entry(app, pane_id, &e_beside, true)}>"Beside"</button>
		);
		ui!(&mut app.ui, gal.head =>
			<button class="btn sm accent" type="button" title="Open (⏎)"
				on:click={move |app: &mut Tern, _| ops::activate_entry(app, pane_id, &e_open, false)}>{if entry.is_dir() { "Open Folder" } else { "Open" }}</button>
		);
		Component::<Tern>::mount(entry.icon, &mut app.ui, ico);

		if entry.is_dir() {
			let card = ui!(&mut app.ui, gal.stage =>
				<div class="ex-gal-folder">
					<span ref=fico class="ex-gal-folder-ico" aria-hidden="true"/>
					<div class="ex-gal-folder-name">{entry.name.clone()}</div>
					<div class="ex-gal-folder-sub">{format!("Folder · {mtime_str}")}</div>
				</div>
			);
			Component::<Tern>::mount(entry.icon, &mut app.ui, card.fico);
		}
	}

	// Horizontal filmstrip
	let mut cursor_node = None;
	for (idx, entry) in entries.iter().take(MAX_RENDERED_ITEMS).enumerate() {
		let is_sel = selected_set.contains(&entry.path);
		let is_cur = cursor_idx == Some(idx);
		let is_cut = cut_paths.contains(&entry.path);
		let mut cls = String::from("ex-strip-item");
		if is_sel || is_cur {
			cls.push_str(" sel");
		}
		if is_cut {
			cls.push_str(" cut");
		}
		let e_click = entry.clone();
		let e_ctx = entry.clone();
		let item = ui!(&mut app.ui, gal.strip =>
			<div class={cls.as_str()} title={entry.name.clone()}
				on:pointerdown={move |app: &mut Tern, ev: &mut Event| {
					ev.stop();
					if ev.button == PointerButton::Secondary {
						select_on_context(app, pane_id, idx, &e_ctx.path);
						super::menu::show_entry_menu(app, pane_id, e_ctx.clone(), ev.x, ev.y);
						return;
					}
					if ev.button != PointerButton::Primary {
						return;
					}
					if ev.clicks >= 2 {
						ops::activate_entry(app, pane_id, &e_click, ev.mods.alt);
					} else {
						select_index(app, pane_id, idx, ev.mods.primary, ev.mods.shift);
					}
				}}>
				<div ref=art class="ex-strip-art">
					<span ref=ico class="ex-strip-ico" aria-hidden="true"/>
				</div>
				<div class="ex-strip-lbl">{entry.name.clone()}</div>
			</div>
		);
		Component::<Tern>::mount(entry.icon, &mut app.ui, item.ico);
		if entry.is_thumbnailable() {
			let key =
				ThumbKey { host, path: entry.path.clone(), mtime: entry.mtime, size: entry.size };
			let thumb = ui!(&mut app.ui, item.art => <div class="ex-thumb"/>).root;
			ThumbCache::request(app, pane_id, key, thumb, true);
		}
		if is_cur {
			cursor_node = Some(item.root);
		}
	}

	(cursor_node, gal.stage)
}

#[allow(clippy::too_many_arguments)]
fn render_inspector_panel(
	app: &mut Tern,
	pane_id: u64,
	block: &ExplorerBlock,
	head_el: NodeId,
	meta_el: NodeId,
	primary: Option<&EntryItem>,
	selected: &[EntryItem],
	all_entries: &[EntryItem],
	now_secs: i64,
) {
	let host = hosts::host_of(pane_id);
	let local = hosts::on_this_machine(host);
	app.ui.clear_children(head_el);
	app.ui.clear_children(meta_el);

	if selected.len() > 1 {
		// Multi-selection summary
		let files = selected.iter().filter(|e| !e.is_dir()).count();
		let folders = selected.len() - files;
		let total_bytes: u64 = selected
			.iter()
			.filter(|e| !e.is_dir())
			.map(|e| e.size)
			.sum();
		ui!(&mut app.ui, head_el =>
			<span class="ex-insp-title">{format!("{} items selected", selected.len())}</span>
		);
		let breakdown = match (folders, files) {
			(0, f) => format!("{f} files"),
			(d, 0) => format!("{d} folders"),
			(d, f) => format!("{d} folders, {f} files"),
		};
		ui!(&mut app.ui, meta_el =>
			<div class="ex-kv">
				<div class="ex-k">"Selection"</div><div class="ex-v">{breakdown}</div>
				<div class="ex-k">"Total Size"</div><div class="ex-v tab">{format_size(total_bytes)}</div>
			</div>
		);
		ui!(&mut app.ui, meta_el =>
			<div class="ex-insp-acts">
				<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::copy_selected(app, pane_id)}>"Copy"</button>
				<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::cut_selected(app, pane_id)}>"Cut"</button>
				<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::duplicate_selected(app, pane_id)}>"Duplicate"</button>
				<button class="btn sm bad" type="button" on:click={move |app: &mut Tern, _| ops::trash_selected(app, pane_id)}>"Trash"</button>
			</div>
		);
		return;
	}

	if let Some(entry) = primary {
		let e_open = entry.clone();
		let ico = ui!(&mut app.ui, head_el => <span class="ex-row-ico" aria-hidden="true"/>).root;
		ui!(&mut app.ui, head_el => <span class="ex-insp-title" title={entry.name.clone()}>{entry.name.clone()}</span>);
		let ql_btn = ui!(&mut app.ui, head_el =>
			<button class="icon-btn sm" type="button" title="Full-pane preview (Space)"
				on:click={move |app: &mut Tern, _| super::toggle_quicklook(app, pane_id)}/>
		)
		.root;
		ui!(&mut app.ui, head_el =>
			<button class="btn sm accent" type="button" title="Open (⏎)"
				on:click={move |app: &mut Tern, ev: &mut Event| ops::activate_entry(app, pane_id, &e_open, ev.mods.alt)}>"Open"</button>
		);
		Component::<Tern>::mount(entry.icon, &mut app.ui, ico);
		Component::<Tern>::mount(Icon::FullScreen, &mut app.ui, ql_btn);
		if entry.is_dir() {
			app.ui.add_class(ql_btn, "off");
		}

		let size_str = if entry.is_dir() || !entry.has_meta {
			String::from("—")
		} else {
			format_size(entry.size)
		};
		let mtime_str = format_mtime(entry.mtime, entry.has_meta, now_secs);
		let perm_str = format_mode(entry.mode, entry.is_dir(), entry.is_link());
		let path_str = entry.path.display().to_string();
		let p_cp = entry.path.clone();
		let p_rev = entry.path.clone();
		let p_term = if entry.is_dir() {
			entry.path.clone()
		} else {
			block.dir.clone()
		};
		let e_beside = entry.clone();

		let grid = ui!(&mut app.ui, meta_el =>
			<div class="ex-kv">
				<div class="ex-k">"Kind"</div><div class="ex-v">{entry.kind_label}</div>
				<div class="ex-k">"Size"</div><div class="ex-v tab">{size_str}</div>
				<div class="ex-k">"Modified"</div><div class="ex-v tab">{mtime_str}</div>
			</div>
		)
		.root;
		let acts = ui!(&mut app.ui, meta_el => <div class="ex-insp-acts"/>).root;
		if !perm_str.is_empty() {
			ui!(&mut app.ui, grid => <div class="ex-k">"Permissions"</div>);
			ui!(&mut app.ui, grid => <div class="ex-v mono">{perm_str}</div>);
		}
		if let Some((letter, tone)) = git_badge(entry.status) {
			let label = match letter {
				"M" => "Modified",
				"A" => "Staged",
				"U" => "Untracked",
				"!" => "Conflicted",
				_ => "Clean",
			};
			ui!(&mut app.ui, grid => <div class="ex-k">"Git"</div>);
			let vcls = format!("ex-v {tone}");
			ui!(&mut app.ui, grid => <div class={vcls.as_str()}>{label}</div>);
		}
		ui!(&mut app.ui, grid => <div class="ex-k">"Path"</div>);
		ui!(&mut app.ui, grid => <div class="ex-v ex-v-path" title={path_str.clone()}>{path_str}</div>);

		if !entry.is_dir() {
			ui!(&mut app.ui, acts =>
				<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::activate_entry(app, pane_id, &e_beside, true)}>"Open Beside"</button>
			);
		} else {
			let p_pin = entry.path.clone();
			let is_pinned = block.pinned.contains(&p_pin);
			ui!(&mut app.ui, acts =>
				<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| {
					app.session.update_explorer(pane_id, |b| { b.toggle_pin(p_pin.clone()); });
					app.render();
				}}>{if is_pinned { "Unpin" } else { "Pin" }}</button>
			);
		}
		ui!(&mut app.ui, acts =>
			<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::open_terminal_here(app, pane_id, p_term.clone())}>"Terminal"</button>
		);
		ui!(&mut app.ui, acts =>
			<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::copy_paths_to_clipboard(app, pane_id, vec![p_cp.clone()])}>"Copy Path"</button>
		);
		if local {
			ui!(&mut app.ui, acts =>
				<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::reveal_in_os(app, host, &p_rev)}>"Reveal"</button>
			);
		}
		return;
	}

	// Empty selection: current folder overview
	let folders = all_entries.iter().filter(|e| e.is_dir()).count();
	let files = all_entries.len() - folders;
	let total_bytes: u64 = all_entries
		.iter()
		.filter(|e| !e.is_dir())
		.map(|e| e.size)
		.sum();
	let dir_str = block.dir.display().to_string();
	let dir_term = block.dir.clone();
	let repo = app
		.stage
		.explorer(pane_id)
		.and_then(|v| v.backend.repo.clone());

	let ico = ui!(&mut app.ui, head_el => <span class="ex-row-ico" aria-hidden="true"/>).root;
	ui!(&mut app.ui, head_el => <span class="ex-insp-title">{block.name().to_owned()}</span>);
	Component::<Tern>::mount(Icon::Folder, &mut app.ui, ico);

	ui!(&mut app.ui, meta_el =>
		<div class="ex-kv">
			<div class="ex-k">"Items"</div><div class="ex-v tab">{format!("{} ({folders} folders, {files} files)", all_entries.len())}</div>
			<div class="ex-k">"Files Size"</div><div class="ex-v tab">{format_size(total_bytes)}</div>
			<div class="ex-k">"Location"</div><div class="ex-v ex-v-path" title={dir_str.clone()}>{dir_str}</div>
		</div>
	);
	let acts = ui!(&mut app.ui, meta_el =>
		<div class="ex-insp-acts">
			<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::create_new(app, pane_id, true)}>"New Folder"</button>
			<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::open_terminal_here(app, pane_id, dir_term.clone())}>"Terminal Here"</button>
		</div>
	).root;
	if let Some(repo) = repo {
		ui!(&mut app.ui, acts =>
			<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::open_git_block(app, pane_id, repo.clone())}>"Git"</button>
		);
	}
}

fn render_quicklook_header(
	app: &mut Tern,
	pane_id: u64,
	head_el: NodeId,
	entry: Option<&EntryItem>,
	cursor: Option<usize>,
	total: usize,
) {
	app.ui.clear_children(head_el);
	let Some(entry) = entry else {
		return;
	};
	let pos = cursor.map_or(String::new(), |c| format!("{} / {}", c + 1, total));
	let e_open = entry.clone();
	let e_beside = entry.clone();
	let ico = ui!(&mut app.ui, head_el => <span class="ex-row-ico" aria-hidden="true"/>).root;
	ui!(&mut app.ui, head_el => <span class="ex-ql-name">{entry.name.clone()}</span>);
	ui!(&mut app.ui, head_el => <span class="ex-ql-meta">{format!("{} · {}", entry.kind_label, if entry.has_meta { format_size(entry.size) } else { String::from("—") })}</span>);
	ui!(&mut app.ui, head_el => <span class="ex-spacer"/>);
	ui!(&mut app.ui, head_el => <span class="ex-ql-pos">{pos}</span>);
	let prev = ui!(&mut app.ui, head_el =>
		<button class="icon-btn sm" type="button" title="Previous (↑)"
			on:click={move |app: &mut Tern, _| step_quicklook(app, pane_id, -1)}/>
	)
	.root;
	let next = ui!(&mut app.ui, head_el =>
		<button class="icon-btn sm" type="button" title="Next (↓)"
			on:click={move |app: &mut Tern, _| step_quicklook(app, pane_id, 1)}/>
	)
	.root;
	ui!(&mut app.ui, head_el =>
		<button class="btn sm" type="button"
			on:click={move |app: &mut Tern, _| {
				super::toggle_quicklook(app, pane_id);
				ops::activate_entry(app, pane_id, &e_beside, true);
			}}>"Open Beside"</button>
	);
	ui!(&mut app.ui, head_el =>
		<button class="btn sm accent" type="button"
			on:click={move |app: &mut Tern, _| {
				super::toggle_quicklook(app, pane_id);
				ops::activate_entry(app, pane_id, &e_open, false);
			}}>"Open"</button>
	);
	let close = ui!(&mut app.ui, head_el =>
		<button class="icon-btn sm" type="button" title="Close preview (Space / Esc)"
			on:click={move |app: &mut Tern, _| super::toggle_quicklook(app, pane_id)}/>
	)
	.root;
	Component::<Tern>::mount(entry.icon, &mut app.ui, ico);
	Component::<Tern>::mount(Icon::ArrowUp, &mut app.ui, prev);
	Component::<Tern>::mount(Icon::ArrowDown, &mut app.ui, next);
	Component::<Tern>::mount(Icon::X, &mut app.ui, close);
}

fn step_quicklook(app: &mut Tern, pane_id: u64, delta: isize) {
	if let Some(view) = app.stage.explorer_mut(pane_id) {
		let len = view.visible.len();
		if len == 0 {
			return;
		}
		let cur = view.cursor.unwrap_or(0) as isize;
		let next = (cur + delta).clamp(0, (len - 1) as isize) as usize;
		view.cursor = Some(next);
		view.anchor = Some(next);
		view.selected.clear();
		view.selected.insert(view.visible[next].path.clone());
		view.scroll_cursor_into_view = true;
	}
	app.render();
}

fn render_status_bar(
	app: &mut Tern,
	pane_id: u64,
	block: &ExplorerBlock,
	left_el: NodeId,
	right_el: NodeId,
	entries: &[EntryItem],
	selected: &[EntryItem],
) {
	app.ui.clear_children(left_el);
	app.ui.clear_children(right_el);

	let count_text = if selected.is_empty() {
		format!("{} {}", entries.len(), if entries.len() == 1 { "item" } else { "items" })
	} else {
		let sel_bytes: u64 = selected
			.iter()
			.filter(|e| !e.is_dir())
			.map(|e| e.size)
			.sum();
		if sel_bytes > 0 {
			format!("{} of {} selected · {}", selected.len(), entries.len(), format_size(sel_bytes))
		} else {
			format!("{} of {} selected", selected.len(), entries.len())
		}
	};
	ui!(&mut app.ui, left_el => <span class="ex-foot-txt">{count_text}</span>);

	let (live, can_undo, can_redo) = app
		.stage
		.explorer(pane_id)
		.map(|v| (v.backend.live, v.backend.can_undo(), v.backend.can_redo()))
		.unwrap_or((true, false, false));

	if !live {
		ui!(&mut app.ui, left_el => <span class="ex-foot-chip">"Polling"</span>);
	}

	if can_undo {
		let u = ui!(&mut app.ui, right_el =>
			<button class="ex-foot-btn" type="button" title="Undo file operation (⌘Z)"
				on:click={move |app: &mut Tern, _| ops::undo(app, pane_id)}>"Undo"</button>
		);
		let _ = u;
	}
	if can_redo {
		ui!(&mut app.ui, right_el =>
			<button class="ex-foot-btn" type="button" title="Redo file operation (⇧⌘Z)"
				on:click={move |app: &mut Tern, _| ops::redo(app, pane_id)}>"Redo"</button>
		);
	}

	// Grid tile size slider (Finder / Explorer style!)
	if block.mode == ViewMode::Grid {
		let cur = block.grid_size;
		let dec = (cur.saturating_sub(16)).max(MIN_GRID_SIZE);
		let inc = (cur.saturating_add(16)).min(MAX_GRID_SIZE);
		ui!(&mut app.ui, right_el =>
			<div class="ex-size-ctl" title="Grid icon size">
				<button class="ex-foot-btn" type="button" title="Smaller icons"
					on:click={move |app: &mut Tern, _| {
						app.session.update_explorer(pane_id, |b| b.grid_size = dec);
						app.render();
					}}>"−"</button>
				<span class="ex-foot-txt tab">{format!("{cur}px")}</span>
				<button class="ex-foot-btn" type="button" title="Larger icons"
					on:click={move |app: &mut Tern, _| {
						app.session.update_explorer(pane_id, |b| b.grid_size = inc);
						app.render();
					}}>"+"</button>
			</div>
		);
	}
}

fn mount_rename_input(
	app: &mut Tern,
	pane_id: u64,
	parent: NodeId,
	path: &Path,
	current_name: &str,
) -> NodeId {
	let from_enter = path.to_path_buf();
	let from_blur = path.to_path_buf();
	let input = ui!(&mut app.ui, parent =>
		<input class="ex-ren" type="text" value={current_name.to_owned()}
			on:pointerdown={|_: &mut Tern, ev: &mut Event| ev.stop()}
			on:keydown={move |app: &mut Tern, ev: &mut Event| {
				match ev.key {
					Some(Key::Enter) => {
						ev.prevent();
						ev.stop();
						let val = app.ui.input_value(ev.target).to_owned();
						ops::commit_rename(app, pane_id, from_enter.clone(), &val);
						super::focus_content(app, pane_id);
					},
					Some(Key::Escape) => {
						ev.prevent();
						ev.stop();
						ops::cancel_rename(app, pane_id);
						super::focus_content(app, pane_id);
					},
					_ => {},
				}
			}}
			on:blur={move |app: &mut Tern, ev: &mut Event| {
				let still = app
					.stage
					.explorer(pane_id)
					.is_some_and(|v| v.renaming.as_deref() == Some(from_blur.as_path()));
				if still {
					let val = app.ui.input_value(ev.target).to_owned();
					ops::commit_rename(app, pane_id, from_blur.clone(), &val);
				}
			}}/>
	)
	.root;
	input
}

fn render_state_card(app: &mut Tern, parent: NodeId, icon: Icon, title: &str, detail: &str) {
	let card = ui!(&mut app.ui, parent =>
		<div class="ex-state">
			<span ref=ico class="ex-state-ico" aria-hidden="true"/>
			<div class="ex-state-title">{title}</div>
			<div class="ex-state-sub">{detail}</div>
		</div>
	);
	Component::<Tern>::mount(icon, &mut app.ui, card.ico);
}

fn render_loading_skeleton(app: &mut Tern, parent: NodeId) {
	let wrap = ui!(&mut app.ui, parent => <div class="ex-skel-wrap"/>).root;
	for i in 0..8 {
		let w = 28 + ((i * 19) % 34);
		let row = ui!(&mut app.ui, wrap =>
			<div class="ex-skel-row">
				<span class="ex-skel-bar" style={format!("width:{w}%")}/>
			</div>
		);
		let _ = row;
	}
}

fn select_index(app: &mut Tern, pane_id: u64, idx: usize, toggle: bool, range: bool) {
	if let Some(view) = app.stage.explorer_mut(pane_id) {
		let Some(path) = view.visible.get(idx).map(|e| e.path.clone()) else {
			return;
		};
		if range {
			let anchor = view.anchor.unwrap_or(view.cursor.unwrap_or(idx));
			view.anchor = Some(anchor);
			view.selected.clear();
			let (lo, hi) = if anchor <= idx {
				(anchor, idx)
			} else {
				(idx, anchor)
			};
			for i in lo..=hi {
				if let Some(e) = view.visible.get(i) {
					view.selected.insert(e.path.clone());
				}
			}
		} else if toggle {
			if !view.selected.remove(&path) {
				view.selected.insert(path);
			}
			view.anchor = Some(idx);
		} else {
			view.selected.clear();
			view.selected.insert(path);
			view.anchor = Some(idx);
		}
		view.cursor = Some(idx);
	}
	app.session.focus(pane_id);
	super::focus_content(app, pane_id);
	app.render();
}

fn select_on_context(app: &mut Tern, pane_id: u64, idx: usize, path: &Path) {
	if let Some(view) = app.stage.explorer_mut(pane_id)
		&& !view.selected.contains(path)
	{
		view.selected.clear();
		view.selected.insert(path.to_path_buf());
		view.cursor = Some(idx);
		view.anchor = Some(idx);
	}
	app.session.focus(pane_id);
	app.render();
}

/// Starts dragging the left sidebar or right inspector divider.
pub fn attach_grip(ui: &mut Ui<Tern>, grip: NodeId, pane_id: u64, left_side: bool) {
	ui.on(grip, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		if ev.button != PointerButton::Primary {
			return;
		}
		ev.prevent();
		ev.stop();
		app.ui.set_pointer_capture(grip);
		let start_w = app.session.pane(pane_id).and_then(|p| p.explorer()).map_or(
			if left_side { 188 } else { 340 },
			|b| {
				if left_side {
					b.sidebar_width
				} else {
					b.preview_width
				}
			},
		);
		if let Some(view) = app.stage.explorer_mut(pane_id) {
			view.dragging_grip =
				Some(super::GripDrag { left_side, start_x: ev.x, start_width: start_w });
		}
	});
	ui.on(grip, EventKind::PointerMove, move |app: &mut Tern, ev: &mut Event| {
		let drag = app.stage.explorer(pane_id).and_then(|v| v.dragging_grip);
		let Some(drag) = drag else {
			return;
		};
		let zoom = crate::view::zoom::factor(app).max(0.5);
		let dx = (ev.x - drag.start_x) / zoom;
		let raw = if drag.left_side {
			f32::from(drag.start_width) + dx
		} else {
			f32::from(drag.start_width) - dx
		};
		let clamped = if drag.left_side {
			raw.clamp(140.0, 320.0).round() as u16
		} else {
			raw.clamp(220.0, 560.0).round() as u16
		};
		app.session.update_explorer(pane_id, |b| {
			if drag.left_side {
				b.sidebar_width = clamped;
			} else {
				b.preview_width = clamped;
			}
		});
		app.render();
	});
	ui.on(grip, EventKind::PointerUp, move |app: &mut Tern, _| {
		app.ui.release_pointer_capture();
		if let Some(view) = app.stage.explorer_mut(pane_id) {
			view.dragging_grip = None;
		}
	});
}
