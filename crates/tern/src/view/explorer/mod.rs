//! Files (Explorer/Finder) block view (`Body::Explorer`):
//! combines macOS Finder and Windows Explorer workflows (List/Details, Grid
//! with GPU-decoded thumbnails, Miller Columns, Gallery, Places sidebar,
//! interactive breadcrumbs + editable path bar, live Preview & Inspector,
//! Space full-pane Quick Look, multi-select, batch file ops & undo, recursive
//! search, git status badges) with Tern's full `stencil-editor` preview stack.

mod backend;
mod input;
mod items;
mod menu;
mod model;
mod ops;
mod preview;
mod thumbs;
mod views;
#[cfg(native)]
pub mod world;

use std::path::PathBuf;

use stencil_code::Mode;
use stencil_editor::EditorMut;
use stencil_hash::HashSet;
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, Key, NodeId, Ui, ui};

use self::{
	backend::ExplorerBackend, model::EntryItem, preview::EmbeddedPreview, thumbs::ThumbCache,
};
use crate::{
	session::{
		explorer::{ExplorerBlock, ViewMode},
		hosts::{self, HostId},
	},
	view::{Tern, woken::Source},
};

/// Shared clipboard for Copy / Cut / Paste across Files blocks in this window.
#[derive(Clone, Debug)]
pub struct ExplorerClipboard {
	pub(crate) host:  HostId,
	pub(crate) paths: Vec<PathBuf>,
	pub(crate) cut:   bool,
}

/// Window-wide manager for Explorer blocks (shared thumbnail cache +
/// clipboard).
#[derive(Default)]
pub struct ExplorerManager {
	pub(crate) thumbs:    ThumbCache,
	pub(crate) clipboard: Option<ExplorerClipboard>,
}

/// Active sidebar / inspector divider drag state.
#[derive(Clone, Copy, Debug)]
pub(super) struct GripDrag {
	pub(super) left_side:   bool,
	pub(super) start_x:     f32,
	pub(super) start_width: u16,
}

/// Mounted Files (Explorer) block view inside a stage pane.
pub struct ExplorerView {
	pub(crate) id: u64,
	pub(crate) root: NodeId,
	pub(crate) btn_sidebar: NodeId,
	pub(crate) btn_back: NodeId,
	pub(crate) btn_forward: NodeId,
	pub(crate) btn_up: NodeId,
	pub(crate) addr_wrap: NodeId,
	/// The breadcrumbs' clip box and the row of crumbs inside it.
	pub(crate) crumbs_el: NodeId,
	pub(crate) crumbs_row: NodeId,
	pub(crate) path_input: NodeId,
	pub(crate) btn_pin: NodeId,
	pub(crate) filter_input: NodeId,
	pub(crate) btn_recursive: NodeId,
	pub(crate) filter_count: NodeId,
	pub(crate) filter_clear: NodeId,
	pub(crate) btn_list: NodeId,
	pub(crate) btn_grid: NodeId,
	pub(crate) btn_columns: NodeId,
	pub(crate) btn_gallery: NodeId,
	pub(crate) btn_sort: NodeId,
	pub(crate) btn_hidden: NodeId,
	pub(crate) btn_new_folder: NodeId,
	pub(crate) btn_preview: NodeId,
	pub(crate) sidebar_el: NodeId,
	pub(crate) sidebar_list: NodeId,
	pub(crate) grip_left: NodeId,
	pub(crate) stage_el: NodeId,
	pub(crate) grip_right: NodeId,
	pub(crate) inspector_el: NodeId,
	pub(crate) inspector_head: NodeId,
	pub(crate) inspector_pv_slot: NodeId,
	pub(crate) inspector_meta: NodeId,
	pub(crate) ql_overlay: NodeId,
	pub(crate) ql_head: NodeId,
	pub(crate) ql_slot: NodeId,
	pub(crate) foot_left: NodeId,
	pub(crate) foot_right: NodeId,
	/// Filesystem worker & tree cache.
	pub(crate) backend: ExplorerBackend,
	/// Embedded live `FileView` preview host.
	pub(crate) preview: EmbeddedPreview,
	/// Sorted/filtered visible entries for the active directory (or search).
	pub(crate) visible: Vec<EntryItem>,
	/// Selected absolute paths.
	pub(crate) selected: HashSet<PathBuf>,
	/// Focused cursor index into `visible`.
	pub(crate) cursor: Option<usize>,
	/// Shift-select anchor index into `visible`.
	pub(crate) anchor: Option<usize>,
	/// Inline filter / recursive search query.
	pub(crate) filter: String,
	/// Whether filter searches subfolders recursively via `stencil-files`.
	pub(crate) recursive_search: bool,
	/// Whether the breadcrumb bar is currently in editable path-input mode.
	pub(crate) editing_path: bool,
	/// Whether the Space full-pane Quick Look overlay is showing.
	pub(crate) quicklook_open: bool,
	/// Active inline rename target path.
	pub(crate) renaming: Option<PathBuf>,
	/// Focus inline rename input on the next render.
	pub(crate) rename_needs_focus: bool,
	/// Path to select once the directory listing arrives.
	pub(crate) pending_select: Option<PathBuf>,
	/// Path to enter inline rename on once the newly created item appears.
	pub(crate) pending_rename: Option<PathBuf>,
	/// Scroll cursor item into view on next render.
	pub(crate) scroll_cursor_into_view: bool,
	/// Type-ahead buffer.
	pub(crate) type_ahead: String,
	/// Timestamp of the last type-ahead character.
	pub(crate) type_ahead_at: f64,
	/// Active resize grip drag.
	pub(crate) dragging_grip: Option<GripDrag>,
	/// What each region last drew; `views` rebuilds only what changed.
	pub(super) shown: views::Shown,
}

impl ExplorerView {
	/// Whether keyboard focus is currently anywhere inside this Files block.
	pub fn holds_focus(&self, ui: &Ui<Tern>) -> bool {
		ui.focused()
			.is_some_and(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root))
	}

	/// Whether an editable text input inside this block currently owns focus.
	pub fn input_has_focus(&self, ui: &Ui<Tern>) -> bool {
		let Some(f) = ui.focused() else {
			return false;
		};
		if f == self.filter_input || f == self.path_input {
			return true;
		}
		ui.has_class(f, "ex-ren")
	}

	/// Focuses the block's main keyboard navigation surface.
	pub fn focus(&self, ui: &mut Ui<Tern>) {
		ui.focus(self.root);
	}

	/// Returns the primary (cursor) selected entry, or the first selected entry.
	pub fn primary_selected(&self) -> Option<&EntryItem> {
		if let Some(cur) = self.cursor
			&& let Some(e) = self.visible.get(cur)
			&& (self.selected.is_empty() || self.selected.contains(&e.path))
		{
			return Some(e);
		}
		self
			.visible
			.iter()
			.find(|e| self.selected.contains(&e.path))
	}

	/// Returns all selected paths in display order.
	pub fn selected_paths(&self) -> Vec<PathBuf> {
		self
			.visible
			.iter()
			.filter(|e| self.selected.contains(&e.path))
			.map(|e| e.path.clone())
			.collect()
	}

	/// Clears transient selection, rename, and path edit state on navigation.
	pub fn clear_selection_and_transient(&mut self) {
		self.selected.clear();
		self.cursor = None;
		self.anchor = None;
		self.renaming = None;
		self.rename_needs_focus = false;
		self.editing_path = false;
		self.quicklook_open = false;
	}
}

/// Mounts a new Files (Explorer) block view inside `body`.
pub fn mount(ui: &mut Ui<Tern>, body: NodeId, id: u64, block: &ExplorerBlock) -> ExplorerView {
	let host = hosts::host_of(id);
	let r = ui!(ui, body =>
		<div class="ex-root" tabindex="-1" role="region" aria-label="Files"
			on:keydown={move |app: &mut Tern, ev: &mut Event| input::on_key(app, id, ev)}>
			<div class="ex-bar">
				<div class="ex-nav-grp">
					<button ref=btn_sidebar class="icon-btn sm ex-tbtn" type="button" title="Toggle sidebar (⌥⌘S)" aria-label="Toggle sidebar"
						on:click={move |app: &mut Tern, _| {
							app.session.update_explorer(id, |b| b.sidebar_open = !b.sidebar_open);
							app.render();
						}}/>
					<button ref=btn_back class="icon-btn sm ex-tbtn" type="button" title="Back (⌘[)" aria-label="Back"
						on:click={move |app: &mut Tern, _| ops::go_back(app, id)}/>
					<button ref=btn_forward class="icon-btn sm ex-tbtn" type="button" title="Forward (⌘])" aria-label="Forward"
						on:click={move |app: &mut Tern, _| ops::go_forward(app, id)}/>
					<button ref=btn_up class="icon-btn sm ex-tbtn" type="button" title="Enclosing folder (⌘↑)" aria-label="Up"
						on:click={move |app: &mut Tern, _| ops::go_up(app, id)}/>
				</div>

				<div ref=addr_wrap class="ex-addr"
					on:click={move |app: &mut Tern, _| start_path_edit(app, id)}>
					<div ref=crumbs_el class="ex-crumbs">
						<div ref=crumbs_row class="ex-crumbs-row"/>
					</div>
					<input ref=path_input class="ex-path-in" type="text" placeholder="Enter path…"
						on:click={|_: &mut Tern, ev: &mut Event| ev.stop()}
						on:keydown={move |app: &mut Tern, ev: &mut Event| {
							match ev.key {
								Some(Key::Enter) => {
									ev.prevent();
									ev.stop();
									let raw = app.ui.input_value(ev.target).to_owned();
									commit_path_edit(app, id, &raw);
								},
								Some(Key::Escape) => {
									ev.prevent();
									ev.stop();
									if let Some(v) = app.stage.explorer_mut(id) {
										v.editing_path = false;
									}
									app.render();
									focus_content(app, id);
								},
								_ => {},
							}
						}}
						on:blur={move |app: &mut Tern, _| {
							if let Some(v) = app.stage.explorer_mut(id)
								&& v.editing_path
							{
								v.editing_path = false;
								app.render();
							}
						}}/>
					<button ref=btn_pin class="icon-btn sm ex-pin-btn" type="button" title="Pin current folder to sidebar" aria-label="Pin folder"
						on:click={move |app: &mut Tern, ev: &mut Event| {
							ev.stop();
							app.session.update_explorer(id, |b| {
								let dir = b.dir.clone();
								b.toggle_pin(dir);
							});
							app.render();
						}}/>
				</div>

				<div class="ex-search-box">
					<span ref=search_ico class="ex-search-ico" aria-hidden="true"/>
					<input ref=filter_input class="ex-search-in" type="text" placeholder="Filter…"
						on:input={move |app: &mut Tern, ev: &mut Event| {
							let q = app.ui.input_value(ev.target).to_owned();
							set_filter(app, id, q);
						}}/>
					<span ref=filter_count class="ex-search-cnt off"/>
					<button ref=btn_recursive class="icon-btn sm ex-rec-btn" type="button" title="Search subfolders recursively" aria-label="Recursive search"
						on:click={move |app: &mut Tern, _| toggle_recursive(app, id)}/>
					<button ref=filter_clear class="icon-btn sm ex-clr-btn off" type="button" title="Clear filter" aria-label="Clear filter"
						on:click={move |app: &mut Tern, _| clear_filter(app, id)}/>
				</div>

				<div class="ex-seg" role="group" aria-label="View mode">
					<button ref=btn_list class="ex-seg-btn" type="button" title="List view (⌘1)" aria-label="List view"
						on:click={move |app: &mut Tern, _| set_mode(app, id, ViewMode::List)}/>
					<button ref=btn_grid class="ex-seg-btn" type="button" title="Grid view (⌘2)" aria-label="Grid view"
						on:click={move |app: &mut Tern, _| set_mode(app, id, ViewMode::Grid)}/>
					<button ref=btn_columns class="ex-seg-btn" type="button" title="Columns view (⌘3)" aria-label="Columns view"
						on:click={move |app: &mut Tern, _| set_mode(app, id, ViewMode::Columns)}/>
					<button ref=btn_gallery class="ex-seg-btn" type="button" title="Gallery view (⌘4)" aria-label="Gallery view"
						on:click={move |app: &mut Tern, _| set_mode(app, id, ViewMode::Gallery)}/>
				</div>

				<div class="ex-tools-grp">
					<button ref=btn_sort class="icon-btn sm ex-tbtn" type="button" title="Sort & group" aria-label="Sort and group"
						on:click={move |app: &mut Tern, ev: &mut Event| {
							menu::show_sort_menu(app, id, ev.target);
						}}/>
					<button ref=btn_hidden class="icon-btn sm ex-tbtn" type="button" title="Show hidden files (⌘.)" aria-label="Show hidden files"
						on:click={move |app: &mut Tern, _| {
							app.session.update_explorer(id, |b| b.show_hidden = !b.show_hidden);
							app.render();
						}}/>
					<button ref=btn_new_folder class="icon-btn sm ex-tbtn" type="button" title="New folder (⇧⌘N)" aria-label="New folder"
						on:click={move |app: &mut Tern, _| ops::create_new(app, id, true)}/>
					<button ref=btn_preview class="icon-btn sm ex-tbtn" type="button" title="Toggle preview & inspector (⌥⌘P)" aria-label="Toggle preview"
						on:click={move |app: &mut Tern, _| {
							app.session.update_explorer(id, |b| b.preview_open = !b.preview_open);
							app.render();
						}}/>
				</div>
			</div>

			<div class="ex-main">
				<aside ref=sidebar_el class="ex-side" aria-label="Places">
					<div ref=sidebar_list class="ex-side-scroll"/>
				</aside>
				<div ref=grip_left class="ex-grip"/>

				<div ref=stage_el class="ex-stage"/>

				<div ref=grip_right class="ex-grip"/>
				<aside ref=inspector_el class="ex-insp" aria-label="Preview and Inspector">
					<div ref=inspector_head class="ex-insp-head"/>
					<div ref=inspector_pv_slot class="ex-insp-pv"/>
					<div ref=inspector_meta class="ex-insp-meta"/>
				</aside>

				<div ref=ql_overlay class="ex-ql-overlay off">
					<div ref=ql_head class="ex-ql-head"/>
					<div ref=ql_slot class="ex-ql-body"/>
				</div>
			</div>

			<footer class="ex-foot">
				<div ref=foot_left class="ex-foot-l"/>
				<div ref=foot_right class="ex-foot-r"/>
			</footer>
		</div>
	);

	// Mount crisp toolbar icons
	Component::<Tern>::mount(Icon::Sidebar, ui, r.btn_sidebar);
	Component::<Tern>::mount(Icon::Back, ui, r.btn_back);
	Component::<Tern>::mount(Icon::Forward, ui, r.btn_forward);
	Component::<Tern>::mount(Icon::ArrowUp, ui, r.btn_up);
	Component::<Tern>::mount(Icon::Pin, ui, r.btn_pin);
	Component::<Tern>::mount(Icon::Search, ui, r.search_ico);
	Component::<Tern>::mount(Icon::ListTree, ui, r.btn_recursive);
	Component::<Tern>::mount(Icon::X, ui, r.filter_clear);
	Component::<Tern>::mount(Icon::List, ui, r.btn_list);
	Component::<Tern>::mount(Icon::Grid, ui, r.btn_grid);
	Component::<Tern>::mount(Icon::Columns, ui, r.btn_columns);
	Component::<Tern>::mount(Icon::Cards, ui, r.btn_gallery);
	Component::<Tern>::mount(Icon::Sliders, ui, r.btn_sort);
	Component::<Tern>::mount(Icon::Eye, ui, r.btn_hidden);
	Component::<Tern>::mount(Icon::FolderPlus, ui, r.btn_new_folder);
	Component::<Tern>::mount(Icon::DockRight, ui, r.btn_preview);

	views::attach_grip(ui, r.grip_left, id, true);
	views::attach_grip(ui, r.grip_right, id, false);
	ui.observe_size(r.stage_el, move |app: &mut Tern, _, size| views::fit_width(app, id, size.w));
	ui.observe_size(r.crumbs_el, move |app: &mut Tern, _, _| views::fit_crumbs(app, id));
	ui.observe_size(r.crumbs_row, move |app: &mut Tern, _, _| views::fit_crumbs(app, id));

	let preview = EmbeddedPreview::mount(ui, r.inspector_pv_slot);

	ExplorerView {
		id,
		root: r.root,
		btn_sidebar: r.btn_sidebar,
		btn_back: r.btn_back,
		btn_forward: r.btn_forward,
		btn_up: r.btn_up,
		addr_wrap: r.addr_wrap,
		crumbs_el: r.crumbs_el,
		crumbs_row: r.crumbs_row,
		path_input: r.path_input,
		btn_pin: r.btn_pin,
		filter_input: r.filter_input,
		btn_recursive: r.btn_recursive,
		filter_count: r.filter_count,
		filter_clear: r.filter_clear,
		btn_list: r.btn_list,
		btn_grid: r.btn_grid,
		btn_columns: r.btn_columns,
		btn_gallery: r.btn_gallery,
		btn_sort: r.btn_sort,
		btn_hidden: r.btn_hidden,
		btn_new_folder: r.btn_new_folder,
		btn_preview: r.btn_preview,
		sidebar_el: r.sidebar_el,
		sidebar_list: r.sidebar_list,
		grip_left: r.grip_left,
		stage_el: r.stage_el,
		grip_right: r.grip_right,
		inspector_el: r.inspector_el,
		inspector_head: r.inspector_head,
		inspector_pv_slot: r.inspector_pv_slot,
		inspector_meta: r.inspector_meta,
		ql_overlay: r.ql_overlay,
		ql_head: r.ql_head,
		ql_slot: r.ql_slot,
		foot_left: r.foot_left,
		foot_right: r.foot_right,
		backend: ExplorerBackend::new(host, block.dir.clone()),
		preview,
		visible: Vec::new(),
		selected: HashSet::default(),
		cursor: None,
		anchor: None,
		filter: String::new(),
		recursive_search: false,
		editing_path: false,
		quicklook_open: false,
		renaming: None,
		rename_needs_focus: false,
		pending_select: None,
		pending_rename: None,
		scroll_cursor_into_view: false,
		type_ahead: String::new(),
		type_ahead_at: 0.0,
		dragging_grip: None,
		shown: views::Shown::default(),
	}
}

/// Synchronizes all mounted Explorer blocks with session state and backend
/// data.
pub fn sync_all(app: &mut Tern) {
	let ids: Vec<u64> = app
		.session
		.panes
		.iter()
		.filter(|p| p.is_explorer())
		.map(|p| p.id)
		.collect();
	for id in ids {
		sync(app, id);
	}
}

/// Synchronizes one Explorer block `pane_id`.
pub fn sync(app: &mut Tern, pane_id: u64) {
	let Some(block) = app
		.session
		.pane(pane_id)
		.and_then(|p| p.explorer())
		.cloned()
	else {
		return;
	};
	let host = hosts::host_of(pane_id);
	let wake = app.source_wake(Source::Explorer);
	if let Some(view) = app.stage.explorer_mut(pane_id) {
		if let (Some(fv), Some(doc)) = (&mut view.preview.view, &view.preview.doc) {
			super::file::sync_preview(&mut app.ui, fv, doc, &app.session.settings.files);
		}
		view.backend.sync_target(
			&app.session,
			wake,
			host,
			&block.dir,
			block.mode,
			block.show_hidden,
			block.show_ignored,
		);
	}
	views::sync_toolbar(app, pane_id, &block);
	views::sync_sidebar(app, pane_id, &block);
	views::sync_stage(app, pane_id, &block);
}

/// Polls all Explorer blocks' filesystem workers, remote thumbnail fetches,
/// thumbnail decoder, and embedded `FileView` previews.
pub fn poll(app: &mut Tern) -> bool {
	let ids: Vec<u64> = app
		.session
		.panes
		.iter()
		.filter(|p| p.is_explorer())
		.map(|p| p.id)
		.collect();
	if ids.is_empty() {
		return false;
	}

	let mut changed = app.explorer.thumbs.poll_decoded(&mut app.ui);

	for id in ids {
		ThumbCache::poll_remote(app, id);
		let (ev_changed, ops_done) = app
			.stage
			.explorer_mut(id)
			.map_or((false, Vec::new()), |v| v.backend.poll());
		if ev_changed {
			changed = true;
		}
		for done in ops_done {
			changed = true;
			ops::handle_op_done(app, done);
		}
		if preview::tick(app, id, true) {
			changed = true;
		}
	}

	if changed {
		app.render();
	}
	changed
}

/// Fits every Explorer block's embedded preview `FileView` after layout.
pub fn fit_all(app: &mut Tern) {
	let Tern { ui, stage, .. } = app;
	for view in stage.explorer_views() {
		view.preview.fit(ui);
	}
}

/// Advances animations / highlighting inside every Explorer block's preview.
pub fn tick_all(app: &mut Tern, window: bool) -> bool {
	let ids: Vec<u64> = app
		.session
		.panes
		.iter()
		.filter(|p| p.is_explorer())
		.map(|p| p.id)
		.collect();
	let mut need = false;
	for id in ids {
		if preview::tick(app, id, window) {
			need = true;
		}
	}
	need
}

/// Whether `pane_id` is an Explorer block hosting an embedded preview
/// `FileView`.
pub fn hosts_preview(app: &Tern, pane_id: u64) -> bool {
	app.stage
		.explorer(pane_id)
		.is_some_and(|v| v.preview.view.is_some())
}

/// Returns `EditorMut` for Explorer block `pane_id`'s embedded preview
/// `FileView`.
pub fn editor(app: &mut Tern, pane_id: u64) -> Option<EditorMut<'_, Tern>> {
	let Tern { ui, stage, .. } = app;
	stage.explorer_mut(pane_id)?.preview.editor_mut(ui)
}

/// Switches the preview mode (e.g. Rendered ↔ Source ↔ Hex) for Explorer block
/// `pane_id`.
pub fn set_preview_mode(app: &mut Tern, pane_id: u64, mode: Mode) {
	preview::set_mode(app, pane_id, mode);
	app.render();
}

/// Opens a new Files (Explorer) block beside the focused pane (or as chosen
/// by the current landing) in the focused pane's directory.
pub fn open(app: &mut Tern) {
	let id = app
		.session
		.open_explorer(None, crate::session::file::Where::Beside);
	app.render();
	focus_content(app, id);
}

/// Producer entry point (`fn(&mut Tern)`) for `view::PRODUCERS`.
pub fn poll_producer(app: &mut Tern) {
	let _ = poll(app);
}

/// Returns a structured JSON snapshot of Explorer block `id` for `view::read`.
pub fn read(app: &Tern, id: u64) -> serde_json::Value {
	let Some(block) = app.session.pane(id).and_then(|p| p.explorer()) else {
		return serde_json::json!({});
	};
	let (items, selected) = app
		.stage
		.explorer(id)
		.map(|v| {
			let items: Vec<&str> = v.visible.iter().take(64).map(|e| e.name.as_str()).collect();
			let sel: Vec<String> = v
				.selected_paths()
				.into_iter()
				.map(|p| p.display().to_string())
				.collect();
			(items, sel)
		})
		.unwrap_or_default();
	serde_json::json!({
		"dir": block.dir.display().to_string(),
		"mode": block.mode.code(),
		"items": items,
		"selected": selected,
	})
}

/// Focuses the block's root for keyboard navigation.
pub fn focus_content(app: &mut Tern, pane_id: u64) {
	if let Some(root) = app.stage.explorer(pane_id).map(|v| v.root) {
		app.ui.focus(root);
	}
}

/// Toggles the Space full-pane Quick Look overlay for the selected file.
pub fn toggle_quicklook(app: &mut Tern, pane_id: u64) {
	let toggled = if let Some(view) = app.stage.explorer_mut(pane_id) {
		if view.quicklook_open {
			view.quicklook_open = false;
			true
		} else if view.primary_selected().is_some_and(|e| !e.is_dir()) {
			view.quicklook_open = true;
			true
		} else {
			false
		}
	} else {
		false
	};
	if toggled {
		app.render();
	}
}

/// Enters inline editable path-bar mode (`⌘L` or clicking the breadcrumb bar)
/// with the current folder's path selected.
pub fn start_path_edit(app: &mut Tern, pane_id: u64) {
	let dir = app
		.session
		.pane(pane_id)
		.and_then(|p| p.explorer())
		.map(|b| b.dir.display().to_string());
	let Some((view, dir)) = app.stage.explorer_mut(pane_id).zip(dir) else {
		return;
	};
	view.editing_path = true;
	let node = view.path_input;
	app.ui.set_input_value(node, &dir);
	app.render();
	app.ui.focus(node);
	app.ui.select_input(node);
}

fn commit_path_edit(app: &mut Tern, pane_id: u64, raw: &str) {
	if let Some(view) = app.stage.explorer_mut(pane_id) {
		view.editing_path = false;
	}
	let trimmed = raw.trim();
	if !trimmed.is_empty() {
		let host = hosts::host_of(pane_id);
		let expanded = if trimmed == "~" && hosts::on_this_machine(host) {
			crate::session::home_dir()
		} else if let Some(rest) = trimmed.strip_prefix("~/")
			&& hosts::on_this_machine(host)
		{
			crate::session::home_dir().join(rest)
		} else {
			PathBuf::from(trimmed)
		};
		ops::navigate(app, pane_id, expanded);
	} else {
		app.render();
	}
	focus_content(app, pane_id);
}

/// Focuses the inline filter/search input (`⌘F` / `/`).
pub fn focus_filter(app: &mut Tern, pane_id: u64) {
	if let Some(node) = app.stage.explorer(pane_id).map(|v| v.filter_input) {
		app.ui.focus(node);
	}
}

/// Clears the filter/search box.
pub fn clear_filter(app: &mut Tern, pane_id: u64) {
	let node = if let Some(view) = app.stage.explorer_mut(pane_id) {
		view.filter.clear();
		view.backend.set_search(String::new());
		Some(view.filter_input)
	} else {
		None
	};
	if let Some(n) = node {
		app.ui.set_input_value(n, "");
	}
	app.render();
}

fn set_filter(app: &mut Tern, pane_id: u64, query: String) {
	if let Some(view) = app.stage.explorer_mut(pane_id) {
		view.filter = query.clone();
		if view.recursive_search {
			view.backend.set_search(query);
		}
	}
	app.render();
}

fn toggle_recursive(app: &mut Tern, pane_id: u64) {
	if let Some(view) = app.stage.explorer_mut(pane_id) {
		view.recursive_search = !view.recursive_search;
		let q = if view.recursive_search {
			view.filter.clone()
		} else {
			String::new()
		};
		view.backend.set_search(q);
	}
	app.render();
}

fn set_mode(app: &mut Tern, pane_id: u64, mode: ViewMode) {
	app.session.update_explorer(pane_id, |b| b.mode = mode);
	app.render();
}
