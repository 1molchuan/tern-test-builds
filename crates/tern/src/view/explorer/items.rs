//! The Files block's stage: List rows, Grid tile rows, Miller column rows and
//! the Gallery filmstrip, drawn in engine virtual containers
//! ([`Ui::set_items`]) so a folder of any size mounts only what shows.
//!
//! [`sync`] rebuilds the mode's frame (scrollers and containers, or the card
//! standing in for entries) and its content (the items' keys and extents)
//! only when they change; the engine then mounts the items in reach through
//! [`mount`] as the stage scrolls. Selection and the cursor mark the mounted
//! items in place, and every item mounted later reads them as it builds.

use std::path::{Path, PathBuf};

use stencil_files::model::Load;
use stencil_tern_icons::Icon;
use stencil_ui::{Component, Event, Items, Key, NodeId, PointerButton, ScrollBlock, Tag, Ui, ui};

use super::{
	ExplorerView,
	model::{EntryItem, format_mtime, format_size, git_badge, group_entries, sort_entries},
	ops,
	thumbs::{ThumbCache, ThumbKey},
};
use crate::{
	session::{
		explorer::{ExplorerBlock, SortKey, ViewMode},
		hosts::{self, HostId},
	},
	view::Tern,
};

/// Heights of a List row and of a group header, in the sheet's px
/// (`.ex-row`, `.ex-group-head`).
const ROW_H: f32 = 28.0;
const GROUP_H: f32 = 30.0;
/// Grid: the gap between tiles and the scroller's side padding
/// (`.ex-grid-row`, `.ex-grid-scroll`).
const TILE_GAP: f32 = 8.0;
const GRID_PAD: f32 = 24.0;
/// Pitch of Miller rows and of filmstrip items (`.ex-col-row`,
/// `.ex-strip-item`).
const COLUMN_ROW: f32 = 27.0;
const STRIP_ITEM: f32 = 86.0;

/// What the item builders read.
pub(super) struct Cx<'a> {
	pub(super) pane_id:  u64,
	pub(super) host:     HostId,
	pub(super) block:    &'a ExplorerBlock,
	/// Paths cut to the clipboard, drawn dimmed.
	pub(super) cut:      &'a [PathBuf],
	pub(super) now_secs: i64,
}

/// The stage's drawn frame and what its virtual containers show.
#[derive(Default)]
pub(super) struct Stage {
	/// Key of the frame: its mode, or the card standing in for entries.
	frame:                 u64,
	/// Key of the content: the entries and how they are laid out.
	content:               u64,
	/// Bumps whenever stage nodes are rebuilt, so what is drawn inside
	/// them (the Miller and Gallery details) redraws.
	pub(super) generation: u64,
	pub(super) slots:      Slots,
	/// What the List or Grid container's items show.
	lines:                 Vec<Line>,
	/// Group headers: title and item count.
	groups:                Vec<(String, usize)>,
	/// The List or Grid item showing each index into `visible`.
	line_of:               Vec<usize>,
	/// Miller columns from the column root down to the current folder.
	columns:               Vec<Column>,
	/// The stage's width in the sheet's px, as last laid out.
	width:                 f32,
	/// Grid: tiles per row the content was laid out with.
	cols:                  usize,
	/// The inline rename field and the entry it renames. A rebuild parks it
	/// ([`keep_rename`]) and the remounted row takes it back, so the listing
	/// changing never interrupts typing.
	rename:                Option<(PathBuf, NodeId)>,
}

impl Stage {
	/// The index into `visible` one Grid row down (or up) from `cursor`, in
	/// the same column or the row's last; across group headers, `None` past
	/// the first and last rows.
	pub(super) fn grid_step(&self, cursor: usize, down: bool) -> Option<usize> {
		let line = *self.line_of.get(cursor)?;
		let Line::Tiles { at, .. } = *self.lines.get(line)? else {
			return None;
		};
		let tiles = |line: &Line| match *line {
			Line::Tiles { at, len } => Some((at, len)),
			Line::Group(_) | Line::Row(_) => None,
		};
		let (next, len) = if down {
			self.lines.get(line + 1..)?.iter().find_map(tiles)
		} else {
			self.lines[..line].iter().rev().find_map(tiles)
		}?;
		Some(next + (cursor - at).min(len - 1))
	}
}

/// Containers of the drawn frame; `None` where its mode has none.
#[derive(Clone, Copy, Default)]
pub(super) struct Slots {
	/// List: the column header.
	head:                 Option<NodeId>,
	/// Grid: the scroller, which carries the tile geometry.
	grid:                 Option<NodeId>,
	/// The List or Grid virtual container ([`Stage::lines`]).
	lines:                Option<NodeId>,
	/// The virtual container whose item `i` shows `visible[i]`: the
	/// filmstrip, or the current folder's Miller column.
	flat:                 Option<NodeId>,
	/// Columns: the row of Miller columns.
	columns:              Option<NodeId>,
	/// Gallery: the header naming the current item, and the stage hosting
	/// its preview.
	pub(super) gal_head:  Option<NodeId>,
	pub(super) gal_stage: Option<NodeId>,
	/// Gallery: the card standing in for a folder's preview.
	pub(super) gal_card:  Option<NodeId>,
	/// Columns: the preview slot and the metadata under it.
	pub(super) col_view:  Option<NodeId>,
	pub(super) col_meta:  Option<NodeId>,
}

/// One item of the List or Grid container.
#[derive(Clone, Copy)]
enum Line {
	/// A group's header: index into [`Stage::groups`].
	Group(usize),
	/// A List row: index into `visible`.
	Row(usize),
	/// A Grid row: the tiles of `visible[at..at + len]`.
	Tiles { at: usize, len: usize },
}

/// One Miller column.
struct Column {
	/// Its virtual container.
	rows:    NodeId,
	/// An ancestor's entries; `None` for the current folder, which shows
	/// `visible`.
	entries: Option<Vec<EntryItem>>,
	/// The ancestor's child leading to the current folder.
	active:  Option<Vec<u8>>,
}

/// Which virtual container of the stage an item belongs to.
#[derive(Clone, Copy)]
enum List {
	/// [`Stage::lines`].
	Lines,
	/// The filmstrip: item `i` shows `visible[i]`.
	Strip,
	/// Miller column `c` ([`Stage::columns`]).
	Column(usize),
}

/// What the stage shows in place of entries.
#[derive(Hash)]
enum Card {
	Loading,
	Failed(String),
	Empty(&'static str, &'static str),
}

/// The entry being renamed, and its field when a rebuild parked it.
#[derive(Clone, Copy)]
struct Rename<'a> {
	path:  &'a Path,
	field: Option<NodeId>,
}

/// Items one mount built that need the app afterwards.
#[derive(Default)]
struct Built {
	thumbs: Vec<(ThumbKey, NodeId, bool)>,
	rename: Option<NodeId>,
}

/// Syncs the stage: its frame and content when their keys changed, then the
/// marks of the selection and the cursor. `entries` keys what the visible
/// entries show, `today` the day their dates are relative to.
pub(super) fn sync(
	ui: &mut Ui<Tern>,
	view: &mut ExplorerView,
	cx: &Cx,
	(entries, today): (u64, jiff::civil::Date),
) {
	let block = cx.block;
	let rec = view.recursive_search && !view.filter.is_empty();
	let card = card(view, block, rec);
	let frame = stencil_hash::hash((block.mode, rec, &card));
	if frame != view.shown.stage.frame {
		view.shown.stage.frame = frame;
		build_frame(ui, view, cx, rec, card.as_ref());
	}
	if card.is_none() {
		let grid = block.mode == ViewMode::Grid && !rec;
		let cols = if grid {
			grid_cols(view.shown.stage.width, block.grid_size)
		} else {
			0
		};
		// Ancestor Miller columns come from the listing, not `visible`.
		let columns = (block.mode == ViewMode::Columns && !rec).then_some(view.backend.rev);
		let content = stencil_hash::hash((
			(entries, columns, frame, today),
			(block.group, block.sort, block.descending),
			(cols, if grid { block.grid_size } else { 0 }),
			cx.cut,
			view.renaming.as_deref(),
		));
		if content != view.shown.stage.content {
			view.shown.stage.content = content;
			// A reflowed Grid keeps the cursor's tile in view.
			if grid && view.shown.stage.cols != 0 && view.shown.stage.cols != cols {
				view.scroll_cursor_into_view = true;
			}
			view.shown.stage.cols = cols;
			build_content(ui, view, cx, rec);
		}
	}
	sync_selection(ui, view);
}

/// Grid tiles per row in a stage `width` (the sheet's px) wide, for tiles
/// at least `tile` px wide.
pub(super) fn grid_cols(width: f32, tile: u16) -> usize {
	let tile = f32::from(tile) + TILE_GAP;
	((width - GRID_PAD + TILE_GAP) / tile).floor().max(1.0) as usize
}

/// Records the stage's laid-out `width` (the sheet's px); whether the Grid
/// now fits a different number of tiles per row.
pub(super) fn set_width(view: &mut ExplorerView, block: &ExplorerBlock, width: f32) -> bool {
	view.shown.stage.width = width;
	block.mode == ViewMode::Grid
		&& view.shown.stage.slots.grid.is_some()
		&& grid_cols(width, block.grid_size) != view.shown.stage.cols
}

/// Height of a Grid tile's art for tiles `tile` px wide (`--ex-art-h`).
fn art_h(tile: u16) -> f32 {
	((f32::from(tile) - 12.0) * 0.75).round()
}

/// Pitch of a Grid tile row: the tile (padding, art, name, size; see
/// `.ex-tile`) and the gap under it.
fn tile_row_h(tile: u16) -> f32 {
	art_h(tile) + 57.0 + TILE_GAP
}

/// The card the stage shows instead of entries, if any.
fn card(view: &ExplorerView, block: &ExplorerBlock, rec: bool) -> Option<Card> {
	if let Some(error) = &view.shown.error {
		return Some(Card::Failed(error.clone()));
	}
	if !view.visible.is_empty() {
		return None;
	}
	if matches!(view.shown.load, Load::Unloaded | Load::Loading) {
		return Some(Card::Loading);
	}
	Some(if rec {
		Card::Empty("No matching files", "Try a shorter search query or clear the filter.")
	} else if block.mode == ViewMode::Columns {
		return None;
	} else if !view.filter.is_empty() {
		Card::Empty("No matching items", "Nothing in this folder matches your filter.")
	} else {
		Card::Empty(
			"This folder is empty",
			"Create a new folder or file from the toolbar or context menu.",
		)
	})
}

/// Moves the live preview out of the stage before stage nodes are freed.
pub(super) fn park_preview(ui: &mut Ui<Tern>, view: &ExplorerView) {
	view.preview.attach_to(ui, view.inspector_pv_slot);
}

/// Makes `container` a closure-driven virtual container of `list`'s items.
fn virtualize(ui: &mut Ui<Tern>, container: NodeId, pane_id: u64, list: List) {
	ui.set_items(container, Items {
		mount:   Box::new(move |app: &mut Tern, i| mount(app, pane_id, list, i)),
		unmount: Box::new(|app: &mut Tern, _, el| app.ui.remove(el)),
	});
}

/// Rebuilds the stage's scrollers and containers for the mode, or the card
/// standing in for entries.
fn build_frame(
	ui: &mut Ui<Tern>,
	view: &mut ExplorerView,
	cx: &Cx,
	rec: bool,
	card: Option<&Card>,
) {
	park_preview(ui, view);
	keep_rename(ui, view);
	let stage_el = view.stage_el;
	ui.clear_children(stage_el);
	let stage = &mut view.shown.stage;
	stage.slots = Slots::default();
	stage.columns.clear();
	stage.content = 0;
	stage.generation += 1;
	let pane_id = cx.pane_id;
	let background = move |app: &mut Tern, ev: &mut Event| {
		if ev.button == PointerButton::Secondary {
			ev.stop();
			super::menu::show_background_menu(app, pane_id, ev.x, ev.y);
		}
	};
	let slots = &mut stage.slots;
	match card {
		Some(Card::Loading) => draw_skeleton(ui, stage_el),
		Some(Card::Failed(error)) => {
			draw_card(ui, stage_el, Icon::Warn, "Cannot open folder", error);
		},
		Some(Card::Empty(title, detail)) => draw_card(ui, stage_el, Icon::Folder, title, detail),
		None if rec || cx.block.mode == ViewMode::List => {
			let r = ui!(ui, stage_el =>
				<div class="ex-list-wrap">
					<div ref=head class="ex-cols-head" role="row"/>
					<div class="ex-list-body" on:pointerdown={background}>
						<div ref=lines class="ex-lines" role="listbox" aria-multiselectable="true"/>
					</div>
				</div>
			);
			virtualize(ui, r.lines, pane_id, List::Lines);
			slots.head = Some(r.head);
			slots.lines = Some(r.lines);
		},
		None => match cx.block.mode {
			ViewMode::Grid => {
				let r = ui!(ui, stage_el =>
					<div class="ex-grid-scroll" on:pointerdown={background}>
						<div ref=lines class="ex-lines" role="listbox" aria-multiselectable="true"/>
					</div>
				);
				virtualize(ui, r.lines, pane_id, List::Lines);
				slots.grid = Some(r.root);
				slots.lines = Some(r.lines);
			},
			ViewMode::Columns => {
				slots.columns = Some(ui!(ui, stage_el => <div class="ex-columns"/>).root);
			},
			ViewMode::Gallery | ViewMode::List => {
				let r = ui!(ui, stage_el =>
					<div class="ex-gal">
						<div ref=head class="ex-gal-head"/>
						<div ref=stage class="ex-gal-stage"/>
						<div class="ex-gal-strip">
							<div ref=items class="ex-strip-items" role="listbox"/>
						</div>
					</div>
				);
				virtualize(ui, r.items, pane_id, List::Strip);
				slots.gal_head = Some(r.head);
				slots.gal_stage = Some(r.stage);
				slots.flat = Some(r.items);
			},
		},
	}
}

/// Before a rebuild frees the items around it, parks the rename field on the
/// root, still attached, so it keeps its text, caret and focus until its
/// row remounts and takes it back; a field whose rename ended goes.
fn keep_rename(ui: &mut Ui<Tern>, view: &mut ExplorerView) {
	let Some((path, field)) = view.shown.stage.rename.take() else {
		return;
	};
	if !ui.contains(field) {
		return;
	}
	if view.renaming.as_deref() == Some(path.as_path()) {
		ui.append(view.root, field);
		ui.add_class(field, "parked");
		view.shown.stage.rename = Some((path, field));
	} else {
		ui.remove(field);
	}
}

/// Lays the visible entries out as the frame's items: their keys and
/// extents, which the engine mounts from as the stage scrolls.
fn build_content(ui: &mut Ui<Tern>, view: &mut ExplorerView, cx: &Cx, rec: bool) {
	park_preview(ui, view);
	keep_rename(ui, view);
	view.shown.stage.generation += 1;
	let slots = view.shown.stage.slots;
	if let Some(head) = slots.head {
		draw_column_head(ui, cx, head);
	}
	if let Some(lines) = slots.lines {
		build_lines(ui, view, cx, lines, rec);
	} else if let Some(wrap) = slots.columns {
		build_columns(ui, view, cx, wrap);
	} else if let Some(strip) = slots.flat {
		ui.set_mounted_items(strip, 0, &[]);
		ui.clear_children(strip);
		ui.set_uniform_items_css(strip, view.visible.len(), STRIP_ITEM);
	}
}

/// Lays the visible entries out as List rows or Grid tile rows under their
/// group headers.
fn build_lines(ui: &mut Ui<Tern>, view: &mut ExplorerView, cx: &Cx, container: NodeId, rec: bool) {
	let block = cx.block;
	let grid = block.mode == ViewMode::Grid && !rec;
	let cols = view.shown.stage.cols.max(1);
	let groups = if rec {
		vec![super::model::EntryGroup {
			title:   String::new(),
			indices: (0..view.visible.len()).collect(),
		}]
	} else {
		group_entries(&view.visible, block.group, cx.now_secs)
	};
	let mut lines = Vec::new();
	let mut titles = Vec::new();
	let mut line_of = vec![0; view.visible.len()];
	for group in groups {
		if !group.title.is_empty() {
			lines.push(Line::Group(titles.len()));
			titles.push((group.title, group.indices.len()));
		}
		if grid {
			for tiles in group.indices.chunks(cols) {
				// Groups are runs of `visible` (`views::refresh_visible`).
				for &i in tiles {
					line_of[i] = lines.len();
				}
				lines.push(Line::Tiles { at: tiles[0], len: tiles.len() });
			}
		} else {
			for i in group.indices {
				line_of[i] = lines.len();
				lines.push(Line::Row(i));
			}
		}
	}

	if let Some(scroller) = view.shown.stage.slots.grid.filter(|_| grid) {
		ui.set_style(scroller, format!("--ex-cols:{cols};--ex-art-h:{}px", art_h(block.grid_size)));
	}
	let zoom = ui.zoom_of(container);
	let extents = [ROW_H, GROUP_H, tile_row_h(block.grid_size)].map(|px| zoom.window(px));
	let visible = &view.visible;
	let keys: Vec<(u64, u64)> = lines
		.iter()
		.map(|line| {
			let key = match *line {
				Line::Group(g) => stencil_hash::hash(("group", &titles[g].0)),
				Line::Row(i) => stencil_hash::hash(&visible[i].path),
				Line::Tiles { at, len } => {
					stencil_hash::hash(("tiles", &visible[at].path, len, block.grid_size))
				},
			};
			(key, 0)
		})
		.collect();
	// The mounted items go; the new ones mount afresh.
	ui.set_mounted_items(container, 0, &[]);
	ui.clear_children(container);
	ui.sync_items(container, keys, |i, _| match lines[i] {
		Line::Row(_) => extents[0],
		Line::Group(_) => extents[1],
		Line::Tiles { .. } => extents[2],
	});
	let stage = &mut view.shown.stage;
	stage.lines = lines;
	stage.groups = titles;
	stage.line_of = line_of;
}

/// Lays out the Miller columns from the column root down to the current
/// folder, whose column shows `visible`, then the preview column.
fn build_columns(ui: &mut Ui<Tern>, view: &mut ExplorerView, cx: &Cx, wrap: NodeId) {
	let block = cx.block;
	ui.clear_children(wrap);
	let chain = view.backend.column_chain();
	let last = chain.len().saturating_sub(1);
	let mut columns = Vec::with_capacity(chain.len());
	for (c, (_, rel, active)) in chain.into_iter().enumerate() {
		let rows = ui!(ui, wrap =>
			<div class="ex-col">
				<div ref=rows class="ex-col-rows" role="listbox"/>
			</div>
		)
		.rows;
		let (entries, len) = if c == last {
			view.shown.stage.slots.flat = Some(rows);
			(None, view.visible.len())
		} else {
			let (_, _, mut items) =
				view
					.backend
					.entries_in(&rel, block.show_hidden, block.show_ignored);
			sort_entries(&mut items, block.sort, block.descending, block.folders_first);
			let len = items.len();
			(Some(items), len)
		};
		ui.set_uniform_items_css(rows, len, COLUMN_ROW);
		virtualize(ui, rows, cx.pane_id, List::Column(c));
		// An ancestor column shows the folder the path continues through.
		if let Some(at) = entries.as_ref().and_then(|items| {
			items
				.iter()
				.position(|e| active.as_deref() == Some(e.raw.as_slice()))
		}) {
			ui.reveal_item(rows, at, ScrollBlock::Nearest);
		}
		columns.push(Column { rows, entries, active });
	}
	let pv = ui!(ui, wrap =>
		<div class="ex-col-pv">
			<div ref=view class="ex-col-pv-view"/>
			<div ref=meta class="ex-col-pv-meta"/>
		</div>
	);
	let stage = &mut view.shown.stage;
	stage.columns = columns;
	stage.slots.col_view = Some(pv.view);
	stage.slots.col_meta = Some(pv.meta);
}

/// Builds item `i` of `list` in Files block `pane_id` (detached; the engine
/// places it), marked with the selection.
fn mount(app: &mut Tern, pane_id: u64, list: List, i: usize) -> NodeId {
	let host = hosts::host_of(pane_id);
	let mut built = Built::default();
	let el = {
		let Tern { ui, stage, session, explorer, .. } = app;
		let (Some(view), Some(block)) =
			(stage.explorer_mut(pane_id), session.pane(pane_id).and_then(|p| p.explorer()))
		else {
			return ui.create(Tag::Div);
		};
		let cut = explorer
			.clipboard
			.as_ref()
			.filter(|c| c.cut && c.host == host)
			.map_or(&[][..], |c| c.paths.as_slice());
		let cx = Cx { pane_id, host, block, cut, now_secs: jiff::Timestamp::now().as_second() };
		let el = match list {
			List::Lines => mount_line(ui, &cx, view, i, &mut built),
			List::Strip => view
				.shown
				.stage
				.slots
				.flat
				.zip(view.visible.get(i))
				.map(|(strip, entry)| strip_item(ui, &cx, strip, entry, i, &mut built)),
			List::Column(c) => view
				.shown
				.stage
				.columns
				.get(c)
				.and_then(|col| match &col.entries {
					None => view
						.visible
						.get(i)
						.map(|entry| column_row(ui, &cx, col.rows, entry, Some(i), false)),
					Some(entries) => entries.get(i).map(|entry| {
						let anc = col.active.as_deref() == Some(entry.raw.as_slice());
						column_row(ui, &cx, col.rows, entry, None, anc)
					}),
				}),
		};
		let Some(el) = el else {
			return ui.create(Tag::Div);
		};
		if !matches!(list, List::Lines) {
			mark(ui, view, el, i);
		}
		ui.detach(el);
		if let (Some(input), Some(path)) = (built.rename, view.renaming.clone()) {
			view.shown.stage.rename = Some((path, input));
			if view.rename_needs_focus {
				ui.after(0.0, move |app: &mut Tern| focus_rename(app, pane_id));
			}
		}
		el
	};
	for (key, node, cover) in built.thumbs {
		ThumbCache::request(app, pane_id, key, node, cover);
	}
	el
}

/// Builds item `i` of the List or Grid container: a group header, a row, or
/// a row of tiles.
fn mount_line(
	ui: &mut Ui<Tern>,
	cx: &Cx,
	view: &ExplorerView,
	i: usize,
	built: &mut Built,
) -> Option<NodeId> {
	let stage = &view.shown.stage;
	let container = stage.slots.lines?;
	let renaming = view.renaming.as_deref().map(|path| Rename {
		path,
		field: stage
			.rename
			.as_ref()
			.filter(|(p, _)| p == path)
			.map(|&(_, field)| field),
	});
	Some(match *stage.lines.get(i)? {
		Line::Group(g) => {
			let (title, count) = stage.groups.get(g)?;
			group_head(ui, container, title, *count)
		},
		Line::Row(idx) => {
			let rel = view.recursive_search && !view.filter.is_empty();
			let row = list_row(ui, cx, container, &view.visible[idx], idx, (rel, renaming), built);
			mark(ui, view, row, idx);
			row
		},
		Line::Tiles { at, len } => {
			let row = ui!(ui, container => <div class="ex-grid-row"/>).root;
			for idx in at..at + len {
				let tile = tile(ui, cx, row, &view.visible[idx], idx, renaming, built);
				mark(ui, view, tile, idx);
			}
			row
		},
	})
}

/// Marks drawn item `node` showing `visible[idx]` with the selection
/// (`sel`) and the cursor (`cur`).
fn mark(ui: &mut Ui<Tern>, view: &ExplorerView, node: NodeId, idx: usize) {
	let sel = view
		.visible
		.get(idx)
		.is_some_and(|e| view.selected.contains(&e.path));
	if ui.has_class(node, "sel") != sel {
		ui.toggle_class(node, "sel", sel);
		ui.set_attr(node, "aria-selected", if sel { "true" } else { "false" });
	}
	ui.toggle_class(node, "cur", view.cursor == Some(idx));
}

/// Marks the mounted items with the selection and the cursor, keeps the
/// item being renamed mounted, and scrolls the cursor into view when asked.
fn sync_selection(ui: &mut Ui<Tern>, view: &mut ExplorerView) {
	let slots = view.shown.stage.slots;
	if let Some(container) = slots.lines {
		for i in ui.mounted_items(container) {
			let Some(el) = ui.item_element(container, i) else {
				continue;
			};
			match view.shown.stage.lines.get(i).copied() {
				Some(Line::Row(idx)) => mark(ui, view, el, idx),
				Some(Line::Tiles { at, len }) => {
					let tiles = ui.children(el).to_vec();
					for (&tile, idx) in tiles.iter().zip(at..at + len) {
						mark(ui, view, tile, idx);
					}
				},
				Some(Line::Group(_)) | None => {},
			}
		}
	}
	if let Some(container) = slots.flat {
		for i in ui.mounted_items(container) {
			if let Some(el) = ui.item_element(container, i) {
				mark(ui, view, el, i);
			}
		}
	}

	let item = |view: &ExplorerView, idx: usize| match (slots.lines, slots.flat) {
		(Some(c), _) => view.shown.stage.line_of.get(idx).map(|&line| (c, line)),
		(None, Some(c)) => Some((c, idx)),
		(None, None) => None,
	};
	let renamed = view
		.renaming
		.as_deref()
		.and_then(|p| view.visible.iter().position(|e| e.path == p))
		.and_then(|idx| item(view, idx));
	if let Some(container) = slots.lines.or(slots.flat) {
		ui.pin_item(container, renamed.map(|(_, i)| i));
	}
	if let Some((container, i)) = renamed.filter(|_| view.rename_needs_focus) {
		ui.reveal_item(container, i, ScrollBlock::Nearest);
	} else if std::mem::take(&mut view.scroll_cursor_into_view)
		&& let Some((container, i)) = view.cursor.and_then(|c| item(view, c))
	{
		ui.reveal_item(container, i, ScrollBlock::Nearest);
	}
}

/// Focuses the rename field of Files block `pane_id` once it is mounted,
/// with the name selected without its extension, as Finder does.
fn focus_rename(app: &mut Tern, pane_id: u64) {
	let Some(view) = app.stage.explorer_mut(pane_id) else {
		return;
	};
	let Some(input) = view
		.shown
		.stage
		.rename
		.as_ref()
		.map(|&(_, field)| field)
		.filter(|&n| view.rename_needs_focus && app.ui.contains(n))
	else {
		return;
	};
	view.rename_needs_focus = false;
	let stem = view
		.renaming
		.as_deref()
		.filter(|p| !view.visible.iter().any(|e| e.path == *p && e.is_dir()))
		.and_then(Path::file_stem)
		.map(|s| s.to_string_lossy().chars().count());
	app.ui.focus(input);
	match stem {
		Some(end) => app.ui.select_input_range(input, 0, end),
		None => app.ui.select_input(input),
	}
}

/// Pointer-down on drawn item `idx`: the context menu, open on a double
/// click, else select.
fn item_down(app: &mut Tern, pane_id: u64, idx: usize, entry: &EntryItem, ev: &mut Event) {
	ev.stop();
	if ev.button == PointerButton::Secondary {
		select_on_context(app, pane_id, idx, &entry.path);
		super::menu::show_entry_menu(app, pane_id, entry.clone(), ev.x, ev.y);
		return;
	}
	if ev.button != PointerButton::Primary {
		return;
	}
	if ev.clicks >= 2 {
		ops::activate_entry(app, pane_id, entry, ev.mods.alt);
	} else {
		select_index(app, pane_id, idx, ev.mods.primary, ev.mods.shift);
	}
}

/// Rebuilds the sortable column header of the List view.
fn draw_column_head(ui: &mut Ui<Tern>, cx: &Cx, head: NodeId) {
	ui.clear_children(head);
	let pane_id = cx.pane_id;
	for (key, label, col) in [
		(SortKey::Name, "Name", "ex-ch-name"),
		(SortKey::Modified, "Date Modified", "ex-ch-date"),
		(SortKey::Size, "Size", "ex-ch-size"),
		(SortKey::Kind, "Kind", "ex-ch-kind"),
	] {
		let on = cx.block.sort == key;
		let arrow = match (on, cx.block.descending) {
			(false, _) => "",
			(true, false) => " ↑",
			(true, true) => " ↓",
		};
		let btn = ui!(ui, head =>
			<button class="ex-ch" class:on={on} type="button"
				on:click={move |app: &mut Tern, _| {
					app.session.update_explorer(pane_id, |b| b.toggle_sort(key));
					app.render();
				}}>
				<span class="ex-ch-lbl">{format!("{label}{arrow}")}</span>
			</button>
		)
		.root;
		ui.add_class(btn, col);
	}
}

/// Builds a group header with its item count.
fn group_head(ui: &mut Ui<Tern>, parent: NodeId, title: &str, count: usize) -> NodeId {
	ui!(ui, parent =>
		<div class="ex-group-head">
			<span class="ex-group-lbl">{title.to_owned()}</span>
			<span class="ex-group-cnt">{count.format_into(&mut std::fmt::NumBuffer::new()).to_owned()}</span>
		</div>
	)
	.root
}

/// Builds the List row of `entry`, index `idx` into `visible`; `rel`
/// (recursive search) shows the match's folder before its name, and the
/// entry being renamed (`renaming`) gets the rename field.
fn list_row(
	ui: &mut Ui<Tern>,
	cx: &Cx,
	parent: NodeId,
	entry: &EntryItem,
	idx: usize,
	(rel, renaming): (bool, Option<Rename>),
	built: &mut Built,
) -> NodeId {
	let pane_id = cx.pane_id;
	let date = format_mtime(entry.mtime, entry.has_meta, cx.now_secs);
	let size = if entry.is_dir() || !entry.has_meta {
		String::from("—")
	} else {
		format_size(entry.size)
	};
	let e = entry.clone();
	let row = ui!(ui, parent =>
		<div class="ex-row" class:cut={cx.cut.contains(&entry.path)}
			class:ign={entry.is_ignored()} class:hid={entry.is_hidden()}
			role="option" aria-selected="false"
			on:pointerdown={move |app: &mut Tern, ev: &mut Event| item_down(app, pane_id, idx, &e, ev)}>
			<div ref=name class="ex-c-name">
				<span ref=ico class="ex-row-ico" aria-hidden="true"/>
			</div>
			<div class="ex-c-date">{date}</div>
			<div class="ex-c-size">{size}</div>
			<div class="ex-c-kind">{entry.kind_label}</div>
		</div>
	);
	Component::<Tern>::mount(entry.icon, ui, row.ico);
	if let Some(rename) = renaming.filter(|r| r.path == entry.path) {
		built.rename = Some(rename_field(ui, pane_id, row.name, entry, rename.field));
		return row.root;
	}
	let rel_dir = rel
		.then(|| String::from_utf8_lossy(&entry.rel).into_owned())
		.and_then(|r| r.rsplit_once('/').map(|(dir, _)| format!("{dir}/")));
	match rel_dir {
		Some(dir) => {
			ui!(ui, row.name =>
				<span class="ex-row-name" title={entry.path.display().to_string()}>
					<span class="ex-rel-dir">{dir}</span>{entry.name.clone()}
				</span>
			);
		},
		None => {
			ui!(ui, row.name => <span class="ex-row-name">{entry.name.clone()}</span>);
		},
	}
	if entry.is_link() {
		ui!(ui, row.name => <span class="ex-link-tag" title="Symbolic link">"↗"</span>);
	}
	git_mark(ui, row.name, entry, "ex-git-b");
	row.root
}

/// Builds the Grid tile of `entry`, index `idx` into `visible`, asking for
/// its thumbnail.
fn tile(
	ui: &mut Ui<Tern>,
	cx: &Cx,
	parent: NodeId,
	entry: &EntryItem,
	idx: usize,
	renaming: Option<Rename>,
	built: &mut Built,
) -> NodeId {
	let pane_id = cx.pane_id;
	let sub = if entry.is_dir() {
		String::from("Folder")
	} else if entry.has_meta {
		format_size(entry.size)
	} else {
		entry.kind_label.to_owned()
	};
	let e = entry.clone();
	let tile = ui!(ui, parent =>
		<div class="ex-tile" class:cut={cx.cut.contains(&entry.path)}
			class:ign={entry.is_ignored()} class:hid={entry.is_hidden()}
			role="option" aria-selected="false" title={entry.name.clone()}
			on:pointerdown={move |app: &mut Tern, ev: &mut Event| item_down(app, pane_id, idx, &e, ev)}>
			<div ref=art class="ex-tile-art">
				<span ref=ico class="ex-tile-ico" aria-hidden="true"/>
			</div>
			<div ref=lbl class="ex-tile-lbl"/>
			<div class="ex-tile-sub">{sub}</div>
		</div>
	);
	Component::<Tern>::mount(entry.icon, ui, tile.ico);
	if entry.is_thumbnailable() {
		let thumb = ui!(ui, tile.art => <div class="ex-thumb"/>).root;
		built.thumbs.push((thumb_key(cx, entry), thumb, false));
	}
	git_mark(ui, tile.art, entry, "ex-tile-git");
	if let Some(rename) = renaming.filter(|r| r.path == entry.path) {
		built.rename = Some(rename_field(ui, pane_id, tile.lbl, entry, rename.field));
	} else {
		ui!(ui, tile.lbl => <span class="ex-tile-name">{entry.name.clone()}</span>);
	}
	tile.root
}

/// Builds the filmstrip item of `entry`, index `idx` into `visible`, asking
/// for its thumbnail.
fn strip_item(
	ui: &mut Ui<Tern>,
	cx: &Cx,
	parent: NodeId,
	entry: &EntryItem,
	idx: usize,
	built: &mut Built,
) -> NodeId {
	let pane_id = cx.pane_id;
	let e = entry.clone();
	let item = ui!(ui, parent =>
		<div class="ex-strip-item" class:cut={cx.cut.contains(&entry.path)}
			role="option" aria-selected="false" title={entry.name.clone()}
			on:pointerdown={move |app: &mut Tern, ev: &mut Event| item_down(app, pane_id, idx, &e, ev)}>
			<div ref=art class="ex-strip-art">
				<span ref=ico class="ex-strip-ico" aria-hidden="true"/>
			</div>
			<div class="ex-strip-lbl">{entry.name.clone()}</div>
		</div>
	);
	Component::<Tern>::mount(entry.icon, ui, item.ico);
	if entry.is_thumbnailable() {
		let thumb = ui!(ui, item.art => <div class="ex-thumb"/>).root;
		built.thumbs.push((thumb_key(cx, entry), thumb, true));
	}
	item.root
}

/// Builds a Miller column row; `last` is its index into the current folder's
/// entries, `None` in an ancestor column, where `anc` marks the folder
/// leading to the current one.
fn column_row(
	ui: &mut Ui<Tern>,
	cx: &Cx,
	col: NodeId,
	entry: &EntryItem,
	last: Option<usize>,
	anc: bool,
) -> NodeId {
	let pane_id = cx.pane_id;
	let e = entry.clone();
	let row = ui!(ui, col =>
		<div class="ex-col-row" class:anc={anc} class:cut={cx.cut.contains(&entry.path)}
			class:ign={entry.is_ignored()} role="option" aria-selected="false"
			on:pointerdown={move |app: &mut Tern, ev: &mut Event| column_down(app, pane_id, last, &e, ev)}>
			<span ref=ico class="ex-row-ico" aria-hidden="true"/>
			<span class="ex-col-name">{entry.name.clone()}</span>
		</div>
	);
	Component::<Tern>::mount(entry.icon, ui, row.ico);
	if entry.is_dir() {
		let chev = ui!(ui, row.root => <span class="ex-col-chev" aria-hidden="true"/>).root;
		Component::<Tern>::mount(Icon::ChevR, ui, chev);
	} else {
		git_mark(ui, row.root, entry, "ex-git-b");
	}
	row.root
}

/// Pointer-down on a Miller row: a folder opens in the next column, a file
/// in an ancestor column opens its folder with the file selected, a file in
/// the current column selects as in the other views.
fn column_down(
	app: &mut Tern,
	pane_id: u64,
	last: Option<usize>,
	entry: &EntryItem,
	ev: &mut Event,
) {
	let opens = ev.button == PointerButton::Primary && entry.is_dir();
	if let Some(idx) = last
		&& !opens
	{
		item_down(app, pane_id, idx, entry, ev);
		return;
	}
	ev.stop();
	if ev.button == PointerButton::Secondary {
		super::menu::show_entry_menu(app, pane_id, entry.clone(), ev.x, ev.y);
		return;
	}
	if ev.button != PointerButton::Primary {
		return;
	}
	if opens {
		ops::navigate(app, pane_id, entry.path.clone());
	} else if let Some(parent) = entry.path.parent().map(Path::to_path_buf) {
		if let Some(v) = app.stage.explorer_mut(pane_id) {
			v.pending_select = Some(entry.path.clone());
		}
		ops::navigate(app, pane_id, parent);
	}
}

/// Appends `entry`'s git status letter, if it has one.
fn git_mark(ui: &mut Ui<Tern>, parent: NodeId, entry: &EntryItem, class: &str) {
	if let Some((letter, tone)) = git_badge(entry.status) {
		let badge = ui!(ui, parent => <span>{letter}</span>).root;
		ui.add_class(badge, class);
		ui.add_class(badge, tone);
	}
}

/// Thumbnail cache key of `entry` on this block's host.
fn thumb_key(cx: &Cx, entry: &EntryItem) -> ThumbKey {
	ThumbKey { host: cx.host, path: entry.path.clone(), mtime: entry.mtime, size: entry.size }
}

/// Puts the inline rename field for `entry` inside `parent`: the `parked`
/// one a rebuild kept, or a new one holding the name.
fn rename_field(
	ui: &mut Ui<Tern>,
	pane_id: u64,
	parent: NodeId,
	entry: &EntryItem,
	parked: Option<NodeId>,
) -> NodeId {
	if let Some(field) = parked.filter(|&f| ui.contains(f)) {
		ui.remove_class(field, "parked");
		ui.append(parent, field);
		return field;
	}
	let from_enter = entry.path.clone();
	let from_blur = entry.path.clone();
	let input = ui!(ui, parent =>
		<input class="ex-ren" type="text"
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
	ui.set_input_value(input, &entry.name);
	input
}

/// Draws a centered state card (an error or an empty folder).
fn draw_card(ui: &mut Ui<Tern>, parent: NodeId, icon: Icon, title: &str, detail: &str) {
	let card = ui!(ui, parent =>
		<div class="ex-state">
			<span ref=ico class="ex-state-ico" aria-hidden="true"/>
			<div class="ex-state-title">{title}</div>
			<div class="ex-state-sub">{detail}</div>
		</div>
	);
	Component::<Tern>::mount(icon, ui, card.ico);
}

/// Draws the loading skeleton.
fn draw_skeleton(ui: &mut Ui<Tern>, parent: NodeId) {
	let wrap = ui!(ui, parent => <div class="ex-skel-wrap"/>).root;
	for i in 0..8 {
		let w = 28 + ((i * 19) % 34);
		ui!(ui, wrap =>
			<div class="ex-skel-row">
				<span class="ex-skel-bar" style={format!("width:{w}%")}/>
			</div>
		);
	}
}

/// Selects item `idx`: alone, toggled into the selection (`toggle`), or as
/// the range from the anchor (`range`).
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
			for e in view.visible.iter().take(hi + 1).skip(lo) {
				view.selected.insert(e.path.clone());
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

/// Selects item `idx` for its context menu unless it is already selected.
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
