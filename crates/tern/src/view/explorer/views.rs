//! Rendering for every surface of the Files (Explorer) block: toolbar and
//! breadcrumbs, the Places sidebar, the List / Grid / Columns / Gallery stage,
//! Preview & Inspector, Quick Look and the status bar.
//!
//! The view is retained ([`Shown`]): each region keeps a key of what it last
//! drew and rebuilds only when that key changes. Selection and the cursor
//! rebuild nothing; they toggle `sel` and `cur` on the drawn items, so a render
//! keeps hover, scroll offsets and a press in progress.

use std::{
	hash::{Hash, Hasher},
	path::{Path, PathBuf},
};

use stencil_files::model::Load;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, NodeId, PointerButton, Ui,
	css::{Length, Property as P},
	ui,
};

use super::{
	ExplorerView,
	backend::ExplorerBackend,
	items::{self, Cx},
	model::{
		EntryItem, PlaceItem, breadcrumbs, format_mode, format_mtime, format_size, git_badge,
		group_entries, local_volumes, sort_entries, standard_favorites,
	},
	ops,
};
use crate::{
	session::{
		explorer::{ExplorerBlock, GroupBy, MAX_GRID_SIZE, MIN_GRID_SIZE, ViewMode},
		file::{FileRef, Where},
		hosts::{self, HostId},
	},
	view::Tern,
};

/// Stage widths (in the sheet's px) below which the root gets each class:
/// the List drops its Kind, then Date, then Size column.
const NARROW: [(f32, &str); 3] = [(600.0, "w-md"), (440.0, "w-sm"), (300.0, "w-xs")];

/// What each region of a mounted Files block last drew, so [`sync_toolbar`],
/// [`sync_sidebar`] and [`sync_stage`] touch only the regions whose inputs
/// changed.
#[derive(Default)]
pub struct Shown {
	/// Key of the breadcrumbs.
	crumbs:           u64,
	/// Key of the Places list.
	places:           u64,
	/// Places rows and the folder each opens; the current folder's is `on`.
	place_rows:       Vec<(PathBuf, NodeId)>,
	/// Local volumes, read once: listing `/Volumes` stalls on sleeping
	/// network mounts.
	volumes:          Option<Vec<PlaceItem>>,
	/// Widths last written to the sidebar and the inspector.
	side_width:       u16,
	insp_width:       u16,
	/// Key of the inputs of [`ExplorerView::visible`].
	visible:          u64,
	/// Key of what the visible entries show, so a listing event that changes
	/// none of it redraws nothing.
	entries:          u64,
	/// Load state and error of the listing `visible` came from.
	pub(super) load:  Load,
	pub(super) error: Option<String>,
	/// The stage's frame and items.
	pub(super) stage: items::Stage,
	/// Key of the selection's details: inspector, gallery and Miller
	/// headers, Quick Look.
	detail:           u64,
	/// Key of the status bar.
	foot:             u64,
}

/// Size observer of the stage ([`Ui::observe_size`]): marks the root with the
/// [`NARROW`] classes its width (window px) falls under, and lays the Grid out
/// again (on the next tick, outside layout) when its rows fit another number
/// of tiles.
pub fn fit_width(app: &mut Tern, pane_id: u64, width: f32) {
	let width = width / crate::view::zoom::factor(app).max(0.5);
	let Tern { ui, stage, session, .. } = app;
	let (Some(view), Some(block)) =
		(stage.explorer_mut(pane_id), session.pane(pane_id).and_then(|p| p.explorer()))
	else {
		return;
	};
	for (limit, class) in NARROW {
		ui.toggle_class(view.root, class, width < limit);
	}
	if items::set_width(view, block, width) {
		ui.after(0.0, move |app: &mut Tern| super::sync(app, pane_id));
	}
}

/// Size observer of the breadcrumbs' box and row: while the path is wider
/// than the bar, the row aligns right under a fade (`clip`), so the current
/// folder stays in view and the root end gives way.
pub fn fit_crumbs(app: &mut Tern, pane_id: u64) {
	let Some((clip, row)) = app
		.stage
		.explorer(pane_id)
		.map(|v| (v.crumbs_el, v.crumbs_row))
	else {
		return;
	};
	let over = app.ui.box_size(row).w > app.ui.box_size(clip).w + 0.5;
	app.ui.toggle_class(clip, "clip", over);
}

/// Syncs the toolbar's toggles, the breadcrumbs and the filter count.
pub fn sync_toolbar(app: &mut Tern, pane_id: u64, block: &ExplorerBlock) {
	let host = hosts::host_of(pane_id);
	let Tern { ui, stage, session, .. } = app;
	let Some(view) = stage.explorer_mut(pane_id) else {
		return;
	};
	ui.toggle_class(view.btn_sidebar, "on", block.sidebar_open);
	ui.toggle_class(view.btn_back, "dis", !block.can_back());
	ui.toggle_class(view.btn_forward, "dis", !block.can_forward());
	ui.toggle_class(view.btn_up, "dis", !block.can_up());
	ui.toggle_class(view.btn_pin, "on", block.pinned.contains(&block.dir));
	ui.toggle_class(view.btn_list, "on", block.mode == ViewMode::List);
	ui.toggle_class(view.btn_grid, "on", block.mode == ViewMode::Grid);
	ui.toggle_class(view.btn_columns, "on", block.mode == ViewMode::Columns);
	ui.toggle_class(view.btn_gallery, "on", block.mode == ViewMode::Gallery);
	ui.toggle_class(view.btn_hidden, "on", block.show_hidden);
	ui.toggle_class(view.btn_preview, "on", block.preview_open);
	ui.toggle_class(view.btn_recursive, "on", view.recursive_search);
	ui.toggle_class(view.filter_clear, "off", view.filter.is_empty());
	ui.toggle_class(view.addr_wrap, "editing", view.editing_path);

	let remote = (!hosts::on_this_machine(host))
		.then(|| session.host(host).map_or("remote", |h| h.name.as_str()));
	let branch = view
		.backend
		.git
		.as_ref()
		.and_then(|g| g.branch.as_deref())
		.filter(|b| !b.is_empty());
	let key = stencil_hash::hash((&block.dir, remote, branch));
	if key != view.shown.crumbs {
		view.shown.crumbs = key;
		draw_crumbs(ui, view.crumbs_row, pane_id, &block.dir, remote, branch);
	}

	let count = (!view.filter.is_empty()).then(|| {
		if view.recursive_search {
			view.backend.search.total as usize
		} else {
			view.visible.len()
		}
	});
	ui.toggle_class(view.filter_count, "off", count.is_none());
	match count {
		Some(n) => ui.set_text(view.filter_count, n.format_into(&mut std::fmt::NumBuffer::new())),
		None => ui.set_text(view.filter_count, ""),
	}
}

/// Draws the breadcrumbs of `dir`: the host chip on a remote host, one button
/// per ancestor, the current folder last, then the git branch.
fn draw_crumbs(
	ui: &mut Ui<Tern>,
	el: NodeId,
	pane_id: u64,
	dir: &Path,
	remote: Option<&str>,
	branch: Option<&str>,
) {
	ui.clear_children(el);
	if let Some(name) = remote {
		ui!(ui, el => <span class="ex-host-chip">{name.to_owned()}</span>);
	}
	let home = remote.is_none().then(crate::session::home_dir);
	let segs = breadcrumbs(dir, home.as_deref());
	let last = segs.len().saturating_sub(1);
	for (i, seg) in segs.into_iter().enumerate() {
		if i > 0 {
			let sep = ui!(ui, el => <span class="ex-crumb-sep" aria-hidden="true"/>).root;
			Component::<Tern>::mount(Icon::ChevR, ui, sep);
		}
		let path = seg.path;
		let tip = path.display().to_string();
		ui!(ui, el =>
			<button class="ex-crumb" class:cur={i == last} type="button" title={tip}
				on:click={move |app: &mut Tern, ev: &mut Event| {
					ev.stop();
					ops::navigate(app, pane_id, path.clone());
				}}>
				<span class="ex-crumb-lbl">{seg.label}</span>
			</button>
		);
	}
	if let Some(branch) = branch {
		let pill = ui!(ui, el =>
			<span class="ex-git-pill" title="Git branch">
				<span ref=ico class="ex-git-ico" aria-hidden="true"/>
				<span class="ex-git-lbl">{branch.to_owned()}</span>
			</span>
		);
		Component::<Tern>::mount(Icon::Branch, ui, pill.ico);
	}
}

/// Syncs the collapsible Places sidebar (Favorites, Workspace, Locations).
pub fn sync_sidebar(app: &mut Tern, pane_id: u64, block: &ExplorerBlock) {
	let host = hosts::host_of(pane_id);
	let Tern { ui, stage, session, .. } = app;
	let Some(view) = stage.explorer_mut(pane_id) else {
		return;
	};
	ui.toggle_class(view.sidebar_el, "off", !block.sidebar_open);
	ui.toggle_class(view.grip_left, "off", !block.sidebar_open);
	if !block.sidebar_open {
		return;
	}
	if view.shown.side_width != block.sidebar_width {
		view.shown.side_width = block.sidebar_width;
		ui.style(view.sidebar_el)
			.set(P::Width, Length::Px(f32::from(block.sidebar_width)));
	}

	// Workspace: the repository, then the folders of this host's other panes.
	let repo = view.backend.repo.as_deref();
	let mut workspace: Vec<&Path> = repo.into_iter().collect();
	for p in &session.panes {
		if workspace.len() >= 6 {
			break;
		}
		let d = p.dir.path.as_path();
		if hosts::host_of(p.id) == host && p.id != pane_id && !d.is_empty() && !workspace.contains(&d)
		{
			workspace.push(d);
		}
	}
	let remote: Vec<(HostId, &str)> = session
		.hosts()
		.iter()
		.filter(|h| !h.is_local() && h.id != host)
		.map(|h| (h.id, h.name.as_str()))
		.collect();

	let key = stencil_hash::hash((host, &block.pinned, &workspace, &remote));
	if key != view.shown.places {
		view.shown.places = key;
		let list = view.sidebar_list;
		ui.clear_children(list);
		let mut rows = Vec::new();
		let favorites = standard_favorites(host, &block.pinned);
		place_section(ui, pane_id, list, "Favorites", &favorites, &mut rows);
		let ws: Vec<PlaceItem> = workspace
			.iter()
			.map(|&p| PlaceItem {
				label: p
					.file_name()
					.and_then(|n| n.to_str())
					.filter(|s| !s.is_empty())
					.map_or_else(|| p.display().to_string(), str::to_owned),
				path: p.to_path_buf(),
				host,
				icon: if Some(p) == repo {
					Icon::Branch
				} else {
					Icon::Folder
				},
				pinned: false,
			})
			.collect();
		place_section(ui, pane_id, list, "Workspace", &ws, &mut rows);
		let volumes = view
			.shown
			.volumes
			.get_or_insert_with(|| local_volumes(host));
		if let Some(items) = place_section(ui, pane_id, list, "Locations", volumes, &mut rows)
			.or_else(|| (!remote.is_empty()).then(|| section(ui, list, "Locations")))
		{
			for (id, name) in remote {
				let row = ui!(ui, items =>
					<button class="ex-side-row" type="button" title={format!("Open remote host {name}")}
						on:click={move |app: &mut Tern, _| {
							app.session.new_explorer(id, PathBuf::from("~"), Where::Beside);
							app.render();
						}}>
						<span ref=ico class="ex-side-ico" aria-hidden="true"/>
						<span class="ex-side-lbl">{name.to_owned()}</span>
					</button>
				);
				Component::<Tern>::mount(Icon::Server, ui, row.ico);
			}
		}
		view.shown.place_rows = rows;
	}
	for (path, row) in &view.shown.place_rows {
		ui.toggle_class(*row, "on", *path == block.dir);
	}
}

/// Appends a titled sidebar section and returns its rows' container.
fn section(ui: &mut Ui<Tern>, parent: NodeId, title: &str) -> NodeId {
	ui!(ui, parent =>
		<div class="ex-side-sec">
			<div class="ex-side-head">{title}</div>
			<div ref=items class="ex-side-items"/>
		</div>
	)
	.items
}

/// Appends a section of `places` (none when empty), recording each row in
/// `rows`; returns the rows' container.
fn place_section(
	ui: &mut Ui<Tern>,
	pane_id: u64,
	parent: NodeId,
	title: &str,
	places: &[PlaceItem],
	rows: &mut Vec<(PathBuf, NodeId)>,
) -> Option<NodeId> {
	if places.is_empty() {
		return None;
	}
	let items = section(ui, parent, title);
	for place in places {
		let path = place.path.clone();
		let menu_path = place.path.clone();
		let (host, pinned) = (place.host, place.pinned);
		let row = ui!(ui, items =>
			<button class="ex-side-row" type="button" title={place.path.display().to_string()}
				on:click={move |app: &mut Tern, _| ops::navigate(app, pane_id, path.clone())}
				on:pointerdown={move |app: &mut Tern, ev: &mut Event| {
					if ev.button == PointerButton::Secondary {
						ev.stop();
						super::menu::show_place_menu(app, pane_id, host, menu_path.clone(), pinned, ev.x, ev.y);
					}
				}}>
				<span ref=ico class="ex-side-ico" aria-hidden="true"/>
				<span class="ex-side-lbl">{place.label.clone()}</span>
			</button>
		);
		Component::<Tern>::mount(place.icon, ui, row.ico);
		rows.push((place.path.clone(), row.root));
	}
	Some(items)
}

/// Syncs the stage for the view mode (or recursive search results), the
/// selection, the Inspector, Quick Look, the live preview and the status bar.
pub fn sync_stage(app: &mut Tern, pane_id: u64, block: &ExplorerBlock) {
	let host = hosts::host_of(pane_id);
	let today = jiff::Zoned::now().date();
	let cut: Vec<PathBuf> = app
		.explorer
		.clipboard
		.as_ref()
		.filter(|c| c.cut && c.host == host)
		.map(|c| c.paths.clone())
		.unwrap_or_default();
	let cx = Cx { pane_id, host, block, cut: &cut, now_secs: jiff::Timestamp::now().as_second() };

	let (show, cleared) = {
		let Tern { ui, stage, .. } = app;
		let Some(view) = stage.explorer_mut(pane_id) else {
			return;
		};
		refresh_visible(view, block, (cx.now_secs, today));
		let rec = view.recursive_search && !view.filter.is_empty();

		for m in ViewMode::ALL {
			ui.toggle_class(view.root, &format!("mode-{}", m.code()), block.mode == m);
		}
		let ql = view.quicklook_open;
		ui.toggle_class(view.root, "ql-open", ql);
		ui.toggle_class(view.ql_overlay, "off", !ql);

		let entries = view.shown.entries;
		items::sync(ui, view, &cx, (entries, today));

		// Right Inspector (List and Grid).
		let insp = block.preview_open && matches!(block.mode, ViewMode::List | ViewMode::Grid);
		ui.toggle_class(view.inspector_el, "off", !insp);
		ui.toggle_class(view.grip_right, "off", !insp);
		if insp && view.shown.insp_width != block.preview_width {
			view.shown.insp_width = block.preview_width;
			ui.style(view.inspector_el)
				.set(P::Width, Length::Px(f32::from(block.preview_width)));
		}

		// Selection details: rebuilt when the selection or what shows it changes.
		let primary = view.primary_selected().cloned();
		let (n_sel, sel_bytes) = view
			.visible
			.iter()
			.filter(|e| view.selected.contains(&e.path))
			.fold((0usize, 0u64), |(n, b), e| (n + 1, b + if e.is_dir() { 0 } else { e.size }));
		let detail = stencil_hash::hash((
			(block.mode, rec, ql, insp, view.shown.stage.generation, view.shown.entries),
			primary.as_ref().map(entry_key),
			(n_sel, sel_bytes, view.cursor, view.visible.len()),
			(&block.dir, &block.pinned, view.backend.repo.as_deref(), today),
		));
		if detail != view.shown.detail {
			view.shown.detail = detail;
			let selected: Vec<&EntryItem> = view
				.visible
				.iter()
				.filter(|e| view.selected.contains(&e.path))
				.collect();
			if insp {
				draw_inspector(
					ui,
					&cx,
					(view.inspector_head, view.inspector_meta),
					primary.as_ref(),
					&selected,
					&view.visible,
					view.backend.repo.as_deref(),
				);
			}
			if let Some(meta) = view.shown.stage.slots.col_meta {
				draw_column_meta(ui, &cx, meta, primary.as_ref());
			}
			if let (Some(head), Some(gal_stage)) =
				(view.shown.stage.slots.gal_head, view.shown.stage.slots.gal_stage)
			{
				draw_gallery_head(
					ui,
					&cx,
					(head, gal_stage),
					&mut view.shown.stage.slots.gal_card,
					primary.as_ref(),
				);
			}
			if ql {
				draw_quicklook_head(
					ui,
					pane_id,
					view.ql_head,
					primary.as_ref(),
					view.cursor,
					view.visible.len(),
				);
			}
		}

		// The one live preview moves to the slot the current mode shows it in.
		let file = primary
			.as_ref()
			.filter(|e| !e.is_dir() && n_sel <= 1)
			.map(|e| FileRef { host, path: e.path.clone() });
		let (slot, folds) = if ql {
			(Some(view.ql_slot), false)
		} else if let Some(gal_stage) = view.shown.stage.slots.gal_stage {
			(Some(gal_stage), false)
		} else if let Some(col_view) = view.shown.stage.slots.col_view {
			(Some(col_view), true)
		} else if insp {
			(Some(view.inspector_pv_slot), true)
		} else {
			(None, false)
		};
		let mut cleared = false;
		let show = match (slot, file) {
			(Some(slot), Some(file)) => {
				view.preview.attach_to(ui, slot);
				ui.remove_class(view.preview.host, "off");
				ui.remove_class(slot, "off");
				Some(file)
			},
			(slot, _) => {
				ui.add_class(view.preview.host, "off");
				if let Some(slot) = slot.filter(|_| folds) {
					ui.add_class(slot, "off");
				}
				if view.preview.target.is_some() {
					view.preview.clear(ui);
					cleared = true;
				}
				None
			},
		};

		let foot = stencil_hash::hash((
			view.visible.len(),
			n_sel,
			sel_bytes,
			view.backend.live,
			view.backend.can_undo(),
			view.backend.can_redo(),
			block.mode == ViewMode::Grid,
			block.grid_size,
		));
		if foot != view.shown.foot {
			view.shown.foot = foot;
			draw_status_bar(
				ui,
				&cx,
				(view.foot_left, view.foot_right),
				&view.backend,
				n_sel,
				sel_bytes,
				view.visible.len(),
			);
		}
		(show, cleared)
	};

	if let Some(file) = show {
		super::preview::show_file(app, pane_id, &file);
	}
	if cleared {
		crate::view::file::cancel_fetches(app, pane_id);
	}
}

/// What of an entry its row, tile and details show.
fn entry_key(e: &EntryItem) -> u64 {
	stencil_hash::hash((
		(&e.path, e.size, e.mtime, e.mode, e.has_meta),
		(e.status, e.kind_label),
		(e.is_ignored(), e.is_hidden(), e.is_link()),
	))
}

/// Recomputes [`ExplorerView::visible`] when the listing, filter or order
/// changed, then lands pending selections and keeps the cursor in range.
///
/// `visible` is in display order: where List and Grid show groups, their
/// entries run group by group, so key steps, ranges and Grid rows follow what
/// shows. `now` (seconds, and the local day) places entries in date groups.
fn refresh_visible(
	view: &mut ExplorerView,
	block: &ExplorerBlock,
	(now_secs, today): (i64, jiff::civil::Date),
) {
	let rec = view.recursive_search && !view.filter.is_empty();
	let grouped =
		!rec && block.group != GroupBy::None && matches!(block.mode, ViewMode::List | ViewMode::Grid);
	let key = stencil_hash::hash((
		view.backend.rev,
		&block.dir,
		&view.filter,
		rec,
		(block.sort, block.descending, block.folders_first),
		(block.show_hidden, block.show_ignored),
		grouped.then_some((block.group, today)),
	));
	if key != view.shown.visible {
		view.shown.visible = key;
		let (load, error, items) = if rec {
			let load = if view.backend.search.answered {
				Load::Loaded
			} else {
				Load::Loading
			};
			(load, None, search_entries(&view.backend))
		} else {
			let (load, error, mut items) = view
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
			if grouped {
				let order: Vec<usize> = group_entries(&items, block.group, now_secs)
					.into_iter()
					.flat_map(|g| g.indices)
					.collect();
				let mut sorted: Vec<Option<EntryItem>> = items.into_iter().map(Some).collect();
				items = order.into_iter().filter_map(|i| sorted[i].take()).collect();
			}
			(load, error, items)
		};
		let mut entries = stencil_hash::hasher();
		for e in &items {
			entry_key(e).hash(&mut entries);
		}
		view.shown.entries = entries.finish();
		view.visible = items;
		view.shown.load = load;
		view.shown.error = error;
		// A rename whose entry left the listing (moved or deleted elsewhere)
		// ends.
		if load == Load::Loaded
			&& view
				.renaming
				.as_ref()
				.is_some_and(|p| !view.visible.iter().any(|e| e.path == *p))
		{
			view.renaming = None;
			view.rename_needs_focus = false;
		}
	}

	if !rec {
		let landed = view
			.pending_select
			.as_ref()
			.and_then(|t| view.visible.iter().position(|e| e.path == *t));
		if let Some(pos) = landed {
			view.selected.clear();
			view.selected.extend(view.pending_select.take());
			view.cursor = Some(pos);
			view.anchor = Some(pos);
			view.scroll_cursor_into_view = true;
		}
		if view
			.pending_rename
			.as_ref()
			.is_some_and(|t| view.visible.iter().any(|e| e.path == *t))
		{
			view.renaming = view.pending_rename.take();
			view.rename_needs_focus = true;
		}
	}
	match view.cursor {
		Some(_) if view.visible.is_empty() => view.cursor = None,
		Some(cur) if cur >= view.visible.len() => view.cursor = Some(view.visible.len() - 1),
		// Gallery always shows an item.
		None if block.mode == ViewMode::Gallery && !view.visible.is_empty() => {
			view.cursor = Some(0);
			view.selected.insert(view.visible[0].path.clone());
		},
		_ => {},
	}
}

/// Entries of the recursive search's matches, in match order.
fn search_entries(backend: &ExplorerBackend) -> Vec<EntryItem> {
	backend
		.search
		.matches
		.iter()
		.map(|m| {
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
				path: stencil_files::proto::join(&backend.root, &m.path),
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
		.collect()
}

/// Rebuilds the metadata under the Miller preview column.
fn draw_column_meta(ui: &mut Ui<Tern>, cx: &Cx, meta: NodeId, primary: Option<&EntryItem>) {
	ui.clear_children(meta);
	let Some(entry) = primary else {
		ui!(ui, meta => <div class="ex-meta-sub">"Select a file to preview"</div>);
		return;
	};
	let pane_id = cx.pane_id;
	let e = entry.clone();
	ui!(ui, meta => <div class="ex-meta-title" title={entry.name.clone()}>{entry.name.clone()}</div>);
	ui!(ui, meta => <div class="ex-meta-sub">{summary(cx, entry)}</div>);
	ui!(ui, meta =>
		<div class="ex-meta-actions">
			<button class="btn sm accent" type="button"
				on:click={move |app: &mut Tern, ev: &mut Event| ops::activate_entry(app, pane_id, &e, ev.mods.alt)}>
				{if entry.is_dir() { "Open Folder" } else { "Open" }}
			</button>
		</div>
	);
}

/// `Kind · Size · Modified` of `entry`.
fn summary(cx: &Cx, entry: &EntryItem) -> String {
	let size = if entry.is_dir() || !entry.has_meta {
		String::from("—")
	} else {
		format_size(entry.size)
	};
	let mtime = format_mtime(entry.mtime, entry.has_meta, cx.now_secs);
	format!("{} · {size} · {mtime}", entry.kind_label)
}

/// Rebuilds the Gallery header for the current item, and the folder card that
/// stands in for a folder's preview.
fn draw_gallery_head(
	ui: &mut Ui<Tern>,
	cx: &Cx,
	(head, stage): (NodeId, NodeId),
	card: &mut Option<NodeId>,
	primary: Option<&EntryItem>,
) {
	ui.clear_children(head);
	if let Some(old) = card.take() {
		ui.remove(old);
	}
	let Some(entry) = primary else {
		return;
	};
	let pane_id = cx.pane_id;
	let (open, beside) = (entry.clone(), entry.clone());
	let ico = ui!(ui, head => <span class="ex-row-ico" aria-hidden="true"/>).root;
	Component::<Tern>::mount(entry.icon, ui, ico);
	ui!(ui, head => <span class="ex-gal-name" title={entry.name.clone()}>{entry.name.clone()}</span>);
	ui!(ui, head => <span class="ex-gal-meta">{summary(cx, entry)}</span>);
	ui!(ui, head => <span class="ex-spacer"/>);
	ui!(ui, head =>
		<button class="btn sm" type="button" title="Full-pane preview (Space)"
			on:click={move |app: &mut Tern, _| super::toggle_quicklook(app, pane_id)}>"Expand"</button>
	);
	ui!(ui, head =>
		<button class="btn sm" type="button" title="Open beside"
			on:click={move |app: &mut Tern, _| ops::activate_entry(app, pane_id, &beside, true)}>"Beside"</button>
	);
	ui!(ui, head =>
		<button class="btn sm accent" type="button" title="Open (⏎)"
			on:click={move |app: &mut Tern, _| ops::activate_entry(app, pane_id, &open, false)}>
			{if entry.is_dir() { "Open Folder" } else { "Open" }}
		</button>
	);
	if entry.is_dir() {
		let mtime = format_mtime(entry.mtime, entry.has_meta, cx.now_secs);
		let folder = ui!(ui, stage =>
			<div class="ex-gal-folder">
				<span ref=ico class="ex-gal-folder-ico" aria-hidden="true"/>
				<div class="ex-gal-folder-name">{entry.name.clone()}</div>
				<div class="ex-gal-folder-sub">{format!("Folder · {mtime}")}</div>
			</div>
		);
		Component::<Tern>::mount(entry.icon, ui, folder.ico);
		*card = Some(folder.root);
	}
}

/// Rebuilds the right Inspector's header and metadata: a summary of a
/// multi-selection, the selected item, or the current folder.
fn draw_inspector(
	ui: &mut Ui<Tern>,
	cx: &Cx,
	(head, meta): (NodeId, NodeId),
	primary: Option<&EntryItem>,
	selected: &[&EntryItem],
	entries: &[EntryItem],
	repo: Option<&Path>,
) {
	ui.clear_children(head);
	ui.clear_children(meta);
	let pane_id = cx.pane_id;
	let host = cx.host;

	if selected.len() > 1 {
		let files = selected.iter().filter(|e| !e.is_dir()).count();
		let folders = selected.len() - files;
		let bytes: u64 = selected
			.iter()
			.filter(|e| !e.is_dir())
			.map(|e| e.size)
			.sum();
		let breakdown = match (folders, files) {
			(0, f) => format!("{f} files"),
			(d, 0) => format!("{d} folders"),
			(d, f) => format!("{d} folders, {f} files"),
		};
		ui!(ui, head => <span class="ex-insp-title">{format!("{} items selected", selected.len())}</span>);
		ui!(ui, meta =>
			<div class="ex-kv">
				<div class="ex-k">"Selection"</div><div class="ex-v">{breakdown}</div>
				<div class="ex-k">"Total Size"</div><div class="ex-v tab">{format_size(bytes)}</div>
			</div>
		);
		ui!(ui, meta =>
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
		let open = entry.clone();
		let ico = ui!(ui, head => <span class="ex-row-ico" aria-hidden="true"/>).root;
		Component::<Tern>::mount(entry.icon, ui, ico);
		ui!(ui, head => <span class="ex-insp-title" title={entry.name.clone()}>{entry.name.clone()}</span>);
		if !entry.is_dir() {
			let ql = ui!(ui, head =>
				<button class="icon-btn sm" type="button" title="Full-pane preview (Space)"
					on:click={move |app: &mut Tern, _| super::toggle_quicklook(app, pane_id)}/>
			)
			.root;
			Component::<Tern>::mount(Icon::FullScreen, ui, ql);
		}
		ui!(ui, head =>
			<button class="btn sm accent" type="button" title="Open (⏎)"
				on:click={move |app: &mut Tern, ev: &mut Event| ops::activate_entry(app, pane_id, &open, ev.mods.alt)}>"Open"</button>
		);

		let size = if entry.is_dir() || !entry.has_meta {
			String::from("—")
		} else {
			format_size(entry.size)
		};
		let path = entry.path.display().to_string();
		let grid = ui!(ui, meta =>
			<div class="ex-kv">
				<div class="ex-k">"Kind"</div><div class="ex-v">{entry.kind_label}</div>
				<div class="ex-k">"Size"</div><div class="ex-v tab">{size}</div>
				<div class="ex-k">"Modified"</div><div class="ex-v tab">{format_mtime(entry.mtime, entry.has_meta, cx.now_secs)}</div>
			</div>
		)
		.root;
		let perms = format_mode(entry.mode, entry.is_dir(), entry.is_link());
		if !perms.is_empty() {
			ui!(ui, grid => <div class="ex-k">"Permissions"</div>);
			ui!(ui, grid => <div class="ex-v mono">{perms}</div>);
		}
		if let Some((letter, tone)) = git_badge(entry.status) {
			let label = match letter {
				"M" => "Modified",
				"A" => "Staged",
				"U" => "Untracked",
				"!" => "Conflicted",
				_ => "Clean",
			};
			ui!(ui, grid => <div class="ex-k">"Git"</div>);
			let v = ui!(ui, grid => <div class="ex-v">{label}</div>).root;
			ui.add_class(v, tone);
		}
		ui!(ui, grid => <div class="ex-k">"Path"</div>);
		ui!(ui, grid => <div class="ex-v ex-v-path" title={path.clone()}>{path}</div>);

		let acts = ui!(ui, meta => <div class="ex-insp-acts"/>).root;
		if entry.is_dir() {
			let pin = entry.path.clone();
			let pinned = cx.block.pinned.contains(&pin);
			ui!(ui, acts =>
				<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| {
					app.session.update_explorer(pane_id, |b| { b.toggle_pin(pin.clone()); });
					app.render();
				}}>{if pinned { "Unpin" } else { "Pin" }}</button>
			);
		} else {
			let beside = entry.clone();
			ui!(ui, acts =>
				<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::activate_entry(app, pane_id, &beside, true)}>"Open Beside"</button>
			);
		}
		let term = if entry.is_dir() {
			entry.path.clone()
		} else {
			cx.block.dir.clone()
		};
		let copy = entry.path.clone();
		ui!(ui, acts =>
			<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::open_terminal_here(app, pane_id, term.clone())}>"Terminal"</button>
		);
		ui!(ui, acts =>
			<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::copy_paths_to_clipboard(app, pane_id, vec![copy.clone()])}>"Copy Path"</button>
		);
		if hosts::on_this_machine(host) {
			let reveal = entry.path.clone();
			ui!(ui, acts =>
				<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::reveal_in_os(app, host, &reveal)}>"Reveal"</button>
			);
		}
		return;
	}

	// Nothing selected: the current folder.
	let folders = entries.iter().filter(|e| e.is_dir()).count();
	let files = entries.len() - folders;
	let bytes: u64 = entries.iter().filter(|e| !e.is_dir()).map(|e| e.size).sum();
	let dir = cx.block.dir.display().to_string();
	let term = cx.block.dir.clone();
	let ico = ui!(ui, head => <span class="ex-row-ico" aria-hidden="true"/>).root;
	Component::<Tern>::mount(Icon::Folder, ui, ico);
	ui!(ui, head => <span class="ex-insp-title">{cx.block.name().to_owned()}</span>);
	ui!(ui, meta =>
		<div class="ex-kv">
			<div class="ex-k">"Items"</div><div class="ex-v tab">{format!("{} ({folders} folders, {files} files)", entries.len())}</div>
			<div class="ex-k">"Files Size"</div><div class="ex-v tab">{format_size(bytes)}</div>
			<div class="ex-k">"Location"</div><div class="ex-v ex-v-path" title={dir.clone()}>{dir}</div>
		</div>
	);
	let acts = ui!(ui, meta =>
		<div class="ex-insp-acts">
			<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::create_new(app, pane_id, true)}>"New Folder"</button>
			<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::open_terminal_here(app, pane_id, term.clone())}>"Terminal Here"</button>
		</div>
	)
	.root;
	if let Some(repo) = repo.map(Path::to_path_buf) {
		ui!(ui, acts =>
			<button class="btn sm" type="button" on:click={move |app: &mut Tern, _| ops::open_git_block(app, pane_id, repo.clone())}>"Git"</button>
		);
	}
}

/// Rebuilds the Quick Look header: the item, its position, stepping and
/// opening.
fn draw_quicklook_head(
	ui: &mut Ui<Tern>,
	pane_id: u64,
	head: NodeId,
	entry: Option<&EntryItem>,
	cursor: Option<usize>,
	total: usize,
) {
	ui.clear_children(head);
	let Some(entry) = entry else {
		return;
	};
	let pos = cursor.map_or(String::new(), |c| format!("{} / {total}", c + 1));
	let size = if entry.has_meta {
		format_size(entry.size)
	} else {
		String::from("—")
	};
	let (open, beside) = (entry.clone(), entry.clone());
	let ico = ui!(ui, head => <span class="ex-row-ico" aria-hidden="true"/>).root;
	Component::<Tern>::mount(entry.icon, ui, ico);
	ui!(ui, head => <span class="ex-ql-name" title={entry.name.clone()}>{entry.name.clone()}</span>);
	ui!(ui, head => <span class="ex-ql-meta">{format!("{} · {size}", entry.kind_label)}</span>);
	ui!(ui, head => <span class="ex-spacer"/>);
	ui!(ui, head => <span class="ex-ql-pos">{pos}</span>);
	let prev = ui!(ui, head =>
		<button class="icon-btn sm" type="button" title="Previous (↑)"
			on:click={move |app: &mut Tern, _| step_quicklook(app, pane_id, -1)}/>
	)
	.root;
	Component::<Tern>::mount(Icon::ArrowUp, ui, prev);
	let next = ui!(ui, head =>
		<button class="icon-btn sm" type="button" title="Next (↓)"
			on:click={move |app: &mut Tern, _| step_quicklook(app, pane_id, 1)}/>
	)
	.root;
	Component::<Tern>::mount(Icon::ArrowDown, ui, next);
	ui!(ui, head =>
		<button class="btn sm" type="button"
			on:click={move |app: &mut Tern, _| {
				super::toggle_quicklook(app, pane_id);
				ops::activate_entry(app, pane_id, &beside, true);
			}}>"Open Beside"</button>
	);
	ui!(ui, head =>
		<button class="btn sm accent" type="button"
			on:click={move |app: &mut Tern, _| {
				super::toggle_quicklook(app, pane_id);
				ops::activate_entry(app, pane_id, &open, false);
			}}>"Open"</button>
	);
	let close = ui!(ui, head =>
		<button class="icon-btn sm" type="button" title="Close preview (Space / Esc)"
			on:click={move |app: &mut Tern, _| super::toggle_quicklook(app, pane_id)}/>
	)
	.root;
	Component::<Tern>::mount(Icon::X, ui, close);
}

/// Moves the Quick Look cursor by `delta` items.
fn step_quicklook(app: &mut Tern, pane_id: u64, delta: isize) {
	if let Some(view) = app.stage.explorer_mut(pane_id) {
		let len = view.visible.len();
		if len == 0 {
			return;
		}
		let next = view
			.cursor
			.unwrap_or(0)
			.saturating_add_signed(delta)
			.min(len - 1);
		view.cursor = Some(next);
		view.anchor = Some(next);
		view.selected.clear();
		view.selected.insert(view.visible[next].path.clone());
		view.scroll_cursor_into_view = true;
	}
	app.render();
}

/// Rebuilds the status bar: counts and selection size, polling, undo/redo and
/// the Grid's icon size.
fn draw_status_bar(
	ui: &mut Ui<Tern>,
	cx: &Cx,
	(left, right): (NodeId, NodeId),
	backend: &ExplorerBackend,
	n_sel: usize,
	sel_bytes: u64,
	total: usize,
) {
	ui.clear_children(left);
	ui.clear_children(right);
	let pane_id = cx.pane_id;
	let text = match (n_sel, sel_bytes) {
		(0, _) => format!("{total} {}", if total == 1 { "item" } else { "items" }),
		(n, 0) => format!("{n} of {total} selected"),
		(n, b) => format!("{n} of {total} selected · {}", format_size(b)),
	};
	ui!(ui, left => <span class="ex-foot-txt">{text}</span>);
	if !backend.live {
		ui!(ui, left => <span class="ex-foot-chip">"Polling"</span>);
	}
	if backend.can_undo() {
		ui!(ui, right =>
			<button class="ex-foot-btn" type="button" title="Undo file operation (⌘Z)"
				on:click={move |app: &mut Tern, _| ops::undo(app, pane_id)}>"Undo"</button>
		);
	}
	if backend.can_redo() {
		ui!(ui, right =>
			<button class="ex-foot-btn" type="button" title="Redo file operation (⇧⌘Z)"
				on:click={move |app: &mut Tern, _| ops::redo(app, pane_id)}>"Redo"</button>
		);
	}
	if cx.block.mode == ViewMode::Grid {
		let cur = cx.block.grid_size;
		let smaller = cur.saturating_sub(16).max(MIN_GRID_SIZE);
		let larger = cur.saturating_add(16).min(MAX_GRID_SIZE);
		ui!(ui, right =>
			<div class="ex-size-ctl" title="Grid icon size">
				<button class="ex-foot-btn" type="button" title="Smaller icons"
					on:click={move |app: &mut Tern, _| {
						app.session.update_explorer(pane_id, |b| b.grid_size = smaller);
						app.render();
					}}>"−"</button>
				<span class="ex-foot-txt tab">{format!("{cur}px")}</span>
				<button class="ex-foot-btn" type="button" title="Larger icons"
					on:click={move |app: &mut Tern, _| {
						app.session.update_explorer(pane_id, |b| b.grid_size = larger);
						app.render();
					}}>"+"</button>
			</div>
		);
	}
}

/// Wires a sidebar (`left_side`) or inspector divider so dragging it resizes
/// that panel.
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
