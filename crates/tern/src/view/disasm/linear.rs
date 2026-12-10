//! Infinite-scroll Linear Disassembly surface for Tern's `DisasmBlock`.
//!
//! Renders a virtualized viewport over millions of virtual rows
//! (`LinearMetrics::total_rows`) by mounting only the visible slice
//! (`~(viewport_h / row_height) + 2` rows) inside a sub-row translated
//! `.da-linear-rows` layer, paired with an interactive `.da-linear-scroll`
//! scrollbar track (`role="scrollbar"`). Supports per-operand click targeting,
//! Shift+Click / Shift+Arrow multi-line range selection with `⌘C` copy, user
//! item color tinting, and a breadcrumb pane header.

use std::{
	fmt::Write as _,
	hash::{Hash as _, Hasher as _},
};

use stencil_disasm::{DisasmLine, LinearRowKind, Token, TokenKind};
use stencil_kit::{MenuItem, ToastLevel};
use stencil_tern_icons::Icon;
use stencil_ui::{
	EventKind, InlineStyle, Key, NodeId, PointerButton, Ui,
	color::Rgba,
	css::{Length, Property, TransformFn},
	ui,
};

use super::{ActiveModal, DisasmView, LINEAR_PAGE_ROWS, LinearState};
use crate::{
	session::{
		Pane,
		disasm::{DisasmBlock, StageSurface},
	},
	view::{Tern, menus as view_menus},
};

/// Default row height in local CSS px when none is configured.
const DEFAULT_ROW_HEIGHT: f32 = 21.0;
/// Fallback viewport height in local CSS px before the first layout pass.
const DEFAULT_VIEWPORT_H: f32 = 520.0;
/// Extra rows rendered past the bottom edge for smooth sub-row gliding.
const OVERSCAN_ROWS: usize = 2;
/// Minimum height of the scrollbar thumb in local CSS px.
const MIN_THUMB_H: f32 = 24.0;
/// Multiplier applied to discrete mouse-wheel deltas to match ~3 rows/notch.
const DISCRETE_WHEEL_SCALE: f64 = 1.4;

/// Internal DOM handles and render fingerprint attached to `.da-linear` via
/// `Ui::set_state`.
struct LinearDom {
	head:             NodeId,
	title_btn:        NodeId,
	title_lbl:        NodeId,
	title_chev:       NodeId,
	rows_layer:       NodeId,
	thumb:            NodeId,
	bytes_btn:        NodeId,
	close_split_btn:  NodeId,
	dragging_thumb:   bool,
	drag_grab_offset: f32,
	last_sig:         Option<RenderSig>,
}

/// Fingerprint of the last rendered visible window to skip redundant DOM
/// rebuilds.
#[derive(Clone, PartialEq, Eq)]
struct RenderSig {
	first_row:         u64,
	visible_count:     usize,
	total_rows:        u64,
	selected_row:      u64,
	cursor_ea:         u64,
	sel_anchor:        Option<u64>,
	show_bytes:        bool,
	bitness:           u32,
	highlight:         Option<String>,
	locked_highlights: Vec<String>,
	content_hash:      u64,
}

/// Mounts the infinite-scroll linear disassembly surface under `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64, state: &mut LinearState) {
	let r = ui!(ui, parent =>
		<div class="da-linear" tabindex="0" aria-label="Linear Disassembly">
			<header ref=head class="da-pane-head" role="toolbar" aria-label="Disassembly controls">
				<button
					ref=title_btn
					class="da-pane-title da-pane-switcher"
					title="Disassembly"
				>
					<span ref=title_lbl class="da-pane-title-lbl">{"Disassembly"}</span>
					<span ref=title_chev class="da-pane-chev hidden" aria-hidden="true">{"▾"}</span>
				</button>
				<span class="da-pane-spacer"/>
				<button
					ref=bytes_btn
					class="btn sm quiet da-pane-act da-pane-toggle"
					aria-pressed="true"
					aria-label="Toggle raw instruction bytes"
					title="Toggle raw instruction bytes"
				>
					<i:binary/>
				</button>
				<button
					ref=close_split_btn
					class="btn sm quiet da-pane-act da-pane-close hidden"
					aria-label="Close split view"
					title="Close split view"
				>
					<i:x/>
				</button>
			</header>
			<div class="da-linear-body">
				<div ref=list class="da-linear-list">
					<div ref=rows_layer class="da-linear-rows"/>
				</div>
				<div
					ref=rail
					class="da-linear-scroll"
					role="scrollbar"
					aria-label="Disassembly scroll position"
					aria-orientation="vertical"
					aria-valuemin="0"
					aria-valuemax="100"
					aria-valuenow="0"
				>
					<div ref=thumb class="da-linear-thumb"/>
				</div>
			</div>
		</div>
	);

	state.root = Some(r.root);
	state.canvas = Some(r.list);
	state.rail = Some(r.rail);
	if state.row_height <= 4.0 {
		state.row_height = DEFAULT_ROW_HEIGHT;
	}

	ui.set_state(r.root, LinearDom {
		head:             r.head,
		title_btn:        r.title_btn,
		title_lbl:        r.title_lbl,
		title_chev:       r.title_chev,
		rows_layer:       r.rows_layer,
		thumb:            r.thumb,
		bytes_btn:        r.bytes_btn,
		close_split_btn:  r.close_split_btn,
		dragging_thumb:   false,
		drag_grab_offset: 0.0,
		last_sig:         None,
	});

	let title_btn = r.title_btn;
	ui.on(title_btn, EventKind::PointerDown, move |app: &mut Tern, ev| {
		if ev.button != PointerButton::Primary {
			return;
		}
		let is_split = app
			.session
			.pane(id)
			.and_then(Pane::disasm)
			.is_some_and(|b| b.split_open);
		if !is_split {
			return;
		}
		ev.stop();
		ev.prevent();
		let rect = app.ui.rect(title_btn);
		open_surface_picker(app, id, rect.x, rect.y + rect.h);
	});
	ui.on(r.bytes_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::toggle_show_bytes(app, id);
	});
	ui.on(r.close_split_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::close_split(app, id);
	});

	// Surface-local keyboard shortcuts (⌘C multi-line copy, Enter follow
	// label/data ref).
	ui.on(r.root, EventKind::KeyDown, move |app: &mut Tern, ev| {
		if app
			.stage
			.disasm(id)
			.is_some_and(|v| !matches!(v.modal, ActiveModal::None))
		{
			return;
		}
		let Some(key_ev) = ev.as_key() else {
			return;
		};
		let mods = key_ev.mods;
		let key = key_ev.key.lowercase();
		if mods.primary && !mods.alt && !mods.secondary && !mods.shift && key == Key::Char('c') {
			copy_selection(app, id);
			ev.stop();
			ev.prevent();
			return;
		}
		if !mods.primary
			&& !mods.alt
			&& !mods.secondary
			&& !mods.shift
			&& key == Key::Enter
			&& follow_row_target(app, id)
		{
			ev.stop();
			ev.prevent();
		}
	});

	// Smooth vertical wheel scrolling across millions of virtual rows.
	ui.on(r.root, EventKind::Wheel, move |app: &mut Tern, ev| {
		if ev.delta.y.abs() <= f32::EPSILON {
			return;
		}
		ev.prevent();
		ev.stop();
		on_wheel(app, id, ev.delta.y, ev.precise);
	});

	// Clicking or dragging the vertical scrollbar track/thumb.
	ui.on(r.rail, EventKind::PointerDown, move |app: &mut Tern, ev| {
		if ev.button != PointerButton::Primary {
			return;
		}
		ev.prevent();
		ev.stop();
		on_rail_down(app, id, ev.y);
	});

	ui.on(r.rail, EventKind::PointerMove, move |app: &mut Tern, ev| {
		on_rail_move(app, id, ev.y, ev);
	});

	for end_kind in [EventKind::PointerUp, EventKind::PointerCancel, EventKind::LostPointerCapture] {
		ui.on(r.rail, end_kind, move |app: &mut Tern, _| {
			on_rail_end(app, id);
		});
	}
}

/// Synchronizes the visible virtualized disassembly rows and scrollbar thumb.
pub fn sync(ui: &mut Ui<Tern>, view: &mut DisasmView, block: &DisasmBlock) {
	let (Some(root), Some(list), Some(rail)) =
		(view.linear.root, view.linear.canvas, view.linear.rail)
	else {
		return;
	};

	let row_h = effective_row_height(&view.linear);
	let rect = ui.rect_now(list);
	let zoom = ui.node(list).style().computed.zoom().max(0.1);
	if rect.h > 1.0 {
		view.linear.viewport_h = rect.h / zoom;
		view.linear.viewport_w = rect.w / zoom;
	}
	let viewport_h = effective_viewport_h(&view.linear);
	let total = view.linear.metrics.total_rows;
	let max_top = max_top_row(total);
	view.linear.top_row = view.linear.top_row.clamp(0.0, max_top);
	if total > 0 && view.linear.selected_row >= total {
		view.linear.selected_row = total - 1;
	}

	let Some((
		head,
		title_btn,
		title_lbl,
		title_chev,
		rows_layer,
		thumb,
		bytes_btn,
		close_split_btn,
		prev_sig,
	)) = ui.state::<LinearDom>(root).map(|d| {
		(
			d.head,
			d.title_btn,
			d.title_lbl,
			d.title_chev,
			d.rows_layer,
			d.thumb,
			d.bytes_btn,
			d.close_split_btn,
			d.last_sig.clone(),
		)
	})
	else {
		return;
	};

	// Keep pane-head breadcrumb & quiet controls synced with block state.
	let crumb = format_breadcrumb(view);
	ui.toggle_class(head, "is-split", block.split_open);
	ui.toggle_class(title_btn, "is-switch", block.split_open);
	ui.toggle_class(title_chev, "hidden", !block.split_open);
	if block.split_open {
		ui.set_text(title_lbl, "Disassembly");
		let tip = if crumb == "Disassembly" {
			String::from("Switch surface in this pane")
		} else {
			format!("Switch surface in this pane · {crumb}")
		};
		ui.set_attr(title_btn, "title", tip);
		ui.set_attr(title_btn, "aria-haspopup", "menu");
	} else {
		ui.set_text(title_lbl, &crumb);
		ui.set_attr(title_btn, "title", crumb);
		ui.remove_attr(title_btn, "aria-haspopup");
	}
	ui.toggle_class(bytes_btn, "on", block.show_bytes);
	ui.set_attr(bytes_btn, "aria-pressed", if block.show_bytes { "true" } else { "false" });
	ui.toggle_class(close_split_btn, "hidden", !block.split_open);

	// Update smooth fractional-row offset on the rows layer every sync.
	let sub_px = (view.linear.top_row.fract() as f32) * row_h;
	ui.style(rows_layer)
		.set(Property::Transform, TransformFn::translate_y(Length::Px(-sub_px)));

	// Update scrollbar thumb geometry and ARIA readout.
	sync_scrollbar(ui, rail, thumb, viewport_h, row_h, total, view.linear.top_row);

	let first_row = view.linear.top_row.floor().max(0.0) as u64;
	let visible_count = visible_row_count(viewport_h, row_h);
	let content_hash = hash_visible_window(&view.linear, first_row, visible_count, total);

	let sig = RenderSig {
		first_row,
		visible_count,
		total_rows: total,
		selected_row: view.linear.selected_row,
		cursor_ea: view.cursor_ea,
		sel_anchor: view.linear_sel_anchor,
		show_bytes: block.show_bytes,
		bitness: view.meta.bitness,
		highlight: view.linear.highlight.clone(),
		locked_highlights: view.linear.locked_highlights.clone(),
		content_hash,
	};

	if prev_sig.as_ref() == Some(&sig) {
		return;
	}

	if let Some(dom) = ui.state_mut::<LinearDom>(root) {
		dom.last_sig = Some(sig);
	}

	render_visible_rows(ui, rows_layer, view, block, first_row, visible_count, row_h);
}

/// Copies the active multi-line EA selection (or current selected row) as
/// formatted assembly text to the system clipboard with a confirmation toast.
pub fn copy_selection(app: &mut Tern, id: u64) {
	let show_bytes = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.is_none_or(|b| b.show_bytes);

	let (text, line_count) = {
		let Some(view) = app.stage.disasm(id) else {
			return;
		};
		let mut rows: Vec<&DisasmLine> = if let Some(anchor) = view.linear_sel_anchor
			&& view.cursor_ea != 0
		{
			let lo = anchor.min(view.cursor_ea);
			let hi = anchor.max(view.cursor_ea);
			let mut matched: Vec<&DisasmLine> = view
				.linear
				.pages
				.values()
				.flat_map(|page| page.iter())
				.filter(|r| r.ea != 0 && r.ea >= lo && r.ea <= hi)
				.collect();
			matched.sort_by_key(|r| r.row_idx);
			matched.dedup_by_key(|r| r.row_idx);
			matched
		} else {
			Vec::new()
		};

		if rows.is_empty() {
			if let Some(cur) = view.linear.row(view.linear.selected_row) {
				rows.push(cur);
			} else if view.cursor_ea != 0
				&& let Some(cur) = view
					.linear
					.pages
					.values()
					.flat_map(|page| page.iter())
					.find(|r| r.ea == view.cursor_ea)
			{
				rows.push(cur);
			}
		}

		if rows.is_empty() {
			return;
		}

		let mut out = String::new();
		for (i, line) in rows.iter().enumerate() {
			if i > 0 {
				out.push('\n');
			}
			let addr = format_row_addr(&line.seg, line.ea, view.meta.bitness);
			let body = format_line_text(line, view);
			if show_bytes && !line.bytes.is_empty() {
				let _ = write!(out, "{addr}  {:<24}  {body}", line.bytes);
			} else if !body.is_empty() {
				let _ = write!(out, "{addr}  {body}");
			} else {
				out.push_str(&addr);
			}
		}
		(out, rows.len())
	};

	if text.is_empty() {
		return;
	}
	let first_line = text.lines().next().unwrap_or("");
	let preview = if first_line.chars().count() > 48 {
		let s: String = first_line.chars().take(47).collect();
		format!("{s}…")
	} else {
		first_line.to_owned()
	};
	let title = if line_count == 1 {
		String::from("Copied assembly line")
	} else {
		format!("Copied {line_count} assembly lines")
	};
	app.ui.copy(text);
	stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, &title, &preview);
}

/// Scrolls the linear viewport so `row_idx` is selected and visible (or
/// centered).
pub fn scroll_to_row(ui: &mut Ui<Tern>, view: &mut DisasmView, row_idx: u64, center: bool) {
	if let Some(list) = view.linear.canvas {
		let rect = ui.rect_now(list);
		let zoom = ui.node(list).style().computed.zoom().max(0.1);
		if rect.h > 1.0 {
			view.linear.viewport_h = rect.h / zoom;
			view.linear.viewport_w = rect.w / zoom;
		}
	}

	let total = view.linear.metrics.total_rows;
	if total == 0 {
		view.linear.selected_row = 0;
		view.linear.top_row = 0.0;
		return;
	}

	let clamped = row_idx.min(total - 1);
	view.linear.selected_row = clamped;

	let row_h = effective_row_height(&view.linear);
	let viewport_h = effective_viewport_h(&view.linear);
	let vis = f64::from((viewport_h / row_h).max(1.0));
	let max_top = max_top_row(total);

	if center {
		let target = (clamped as f64 - (vis - 1.0) * 0.5).clamp(0.0, max_top);
		view.linear.top_row = target;
	} else {
		let r = clamped as f64;
		if r < view.linear.top_row {
			view.linear.top_row = r;
		} else if r >= view.linear.top_row + (vis - 1.0).max(1.0) {
			view.linear.top_row = (r - (vis - 2.0).max(1.0)).clamp(0.0, max_top);
		}
	}
	view.linear.top_row = view.linear.top_row.clamp(0.0, max_top);
}

/// Moves the linear disassembly row selection by `delta` rows and synchronizes
/// EA.
pub fn step_row(app: &mut Tern, id: u64, delta: i64) {
	let target_ea = {
		let Some(view) = app.stage.disasm_mut(id) else {
			return;
		};
		let total = view.linear.metrics.total_rows;
		if total == 0 {
			return;
		}
		let max_row = total - 1;
		let next = if delta >= 0 {
			view
				.linear
				.selected_row
				.saturating_add(delta as u64)
				.min(max_row)
		} else {
			view
				.linear
				.selected_row
				.saturating_sub(delta.unsigned_abs())
		};
		scroll_to_row(&mut app.ui, view, next, false);
		view.linear.row(next).map(|r| r.ea).filter(|&ea| ea != 0)
	};

	ensure_visible_pages(app, id);

	if let Some(ea) = target_ea {
		super::sync_ea(app, id, ea);
	} else {
		app.render();
	}
}

// ---------------------------------------------------------------------------
// Input handlers & page prefetching
// ---------------------------------------------------------------------------

fn follow_row_target(app: &mut Tern, id: u64) -> bool {
	let target = app.stage.disasm(id).and_then(|v| {
		let line = v.linear.row(v.linear.selected_row)?;
		line
			.branch_to
			.or_else(|| line.tokens.iter().find_map(|t| t.target))
	});
	let Some(dst) = target else {
		return false;
	};
	super::jump_to(app, id, dst);
	true
}

fn on_wheel(app: &mut Tern, id: u64, delta_y: f32, precise: bool) {
	let list_node = app.stage.disasm(id).and_then(|v| v.linear.canvas);
	let zoom = list_node.map_or(1.0, |n| app.ui.zoom_of(n).at_least(0.1).factor());

	let changed = if let Some(view) = app.stage.disasm_mut(id) {
		if let Some(list) = list_node {
			let rect = app.ui.rect_now(list);
			if rect.h > 1.0 {
				view.linear.viewport_h = rect.h / zoom;
				view.linear.viewport_w = rect.w / zoom;
			}
		}
		let total = view.linear.metrics.total_rows;
		if total <= 1 {
			false
		} else {
			let row_px = f64::from(effective_row_height(&view.linear) * zoom).max(1.0);
			let scale = if precise { 1.0 } else { DISCRETE_WHEEL_SCALE };
			let delta_rows = f64::from(delta_y) / row_px * scale;
			let max_top = max_top_row(total);
			let next = (view.linear.top_row + delta_rows).clamp(0.0, max_top);
			let moved = (next - view.linear.top_row).abs() > 1e-6;
			view.linear.top_row = next;
			moved
		}
	} else {
		false
	};

	if changed {
		ensure_visible_pages(app, id);
		app.render();
	}
}

fn on_rail_down(app: &mut Tern, id: u64, pointer_y: f32) {
	let Some((root, rail, thumb)) = app.stage.disasm(id).and_then(|v| {
		let root = v.linear.root?;
		let rail = v.linear.rail?;
		let thumb = app.ui.state::<LinearDom>(root)?.thumb;
		Some((root, rail, thumb))
	}) else {
		return;
	};

	let track_rect = app.ui.rect(rail);
	let thumb_rect = app.ui.rect(thumb);
	let on_thumb = pointer_y >= thumb_rect.y && pointer_y <= thumb_rect.y + thumb_rect.h;
	let grab_offset = if on_thumb {
		pointer_y - thumb_rect.y
	} else {
		thumb_rect.h * 0.5
	};

	if let Some(dom) = app.ui.state_mut::<LinearDom>(root) {
		dom.dragging_thumb = true;
		dom.drag_grab_offset = grab_offset;
	}
	app.ui.toggle_class(rail, "is-dragging", true);
	app.ui.set_pointer_capture(rail);

	if !on_thumb {
		scrub_to_pointer(app, id, track_rect.y, track_rect.h, thumb_rect.h, grab_offset, pointer_y);
	}
}

fn on_rail_move(app: &mut Tern, id: u64, pointer_y: f32, ev: &mut stencil_ui::Event) {
	let Some((rail, thumb, dragging, grab_offset)) = app.stage.disasm(id).and_then(|v| {
		let root = v.linear.root?;
		let rail = v.linear.rail?;
		let dom = app.ui.state::<LinearDom>(root)?;
		Some((rail, dom.thumb, dom.dragging_thumb, dom.drag_grab_offset))
	}) else {
		return;
	};
	if !dragging {
		return;
	}
	ev.prevent();
	let track_rect = app.ui.rect(rail);
	let thumb_rect = app.ui.rect(thumb);
	scrub_to_pointer(app, id, track_rect.y, track_rect.h, thumb_rect.h, grab_offset, pointer_y);
}

fn on_rail_end(app: &mut Tern, id: u64) {
	let Some((root, rail)) = app
		.stage
		.disasm(id)
		.and_then(|v| Some((v.linear.root?, v.linear.rail?)))
	else {
		return;
	};
	let was_dragging = app
		.ui
		.state_mut::<LinearDom>(root)
		.is_some_and(|dom| std::mem::replace(&mut dom.dragging_thumb, false));
	if was_dragging {
		app.ui.toggle_class(rail, "is-dragging", false);
		app.ui.release_pointer_capture();
	}
}

fn scrub_to_pointer(
	app: &mut Tern,
	id: u64,
	track_y: f32,
	track_h: f32,
	thumb_h: f32,
	grab_offset: f32,
	pointer_y: f32,
) {
	let travel = (track_h - thumb_h).max(1.0);
	let pos = (pointer_y - track_y - grab_offset).clamp(0.0, travel);
	let frac = f64::from(pos / travel).clamp(0.0, 1.0);

	if let Some(view) = app.stage.disasm_mut(id) {
		let max_top = max_top_row(view.linear.metrics.total_rows);
		view.linear.top_row = (frac * max_top).clamp(0.0, max_top);
	}
	ensure_visible_pages(app, id);
	app.render();
}

/// Requests all pages overlapping the visible viewport plus one prefetch page
/// above & below.
fn ensure_visible_pages(app: &mut Tern, id: u64) {
	let Some((first_page, last_page, total_rows)) = app.stage.disasm(id).map(|v| {
		let row_h = effective_row_height(&v.linear);
		let vp_h = effective_viewport_h(&v.linear);
		let first_row = v.linear.top_row.floor().max(0.0) as u64;
		let vis = visible_row_count(vp_h, row_h) as u64;
		let fp = first_row / LINEAR_PAGE_ROWS;
		let lp = first_row.saturating_add(vis) / LINEAR_PAGE_ROWS;
		(fp, lp, v.linear.metrics.total_rows)
	}) else {
		return;
	};
	if total_rows == 0 {
		return;
	}
	let max_page = (total_rows - 1) / LINEAR_PAGE_ROWS;
	let start_page = first_page.saturating_sub(1);
	let end_page = last_page.saturating_add(1).min(max_page);
	for page in start_page..=end_page {
		super::request_linear_page(app, id, page);
	}
}

// ---------------------------------------------------------------------------
// Virtualized row rendering
// ---------------------------------------------------------------------------

fn render_visible_rows(
	ui: &mut Ui<Tern>,
	rows_layer: NodeId,
	view: &DisasmView,
	block: &DisasmBlock,
	first_row: u64,
	visible_count: usize,
	row_h: f32,
) {
	ui.clear_children(rows_layer);

	let total = view.linear.metrics.total_rows;
	if total == 0 {
		ui!(ui, rows_layer =>
			<div class="da-linear-empty">{"No disassembly rows available"}</div>
		);
		return;
	}

	let end_row = first_row.saturating_add(visible_count as u64).min(total);
	let show_bytes = block.show_bytes;

	for row_idx in first_row..end_row {
		if let Some(line) = view.linear.row(row_idx) {
			mount_line_row(ui, rows_layer, row_idx, line, view, show_bytes, row_h);
		} else {
			mount_loading_row(ui, rows_layer, row_idx, view, show_bytes, row_h);
		}
	}
}

fn mount_line_row(
	ui: &mut Ui<Tern>,
	parent: NodeId,
	row_idx: u64,
	line: &DisasmLine,
	view: &DisasmView,
	show_bytes: bool,
	row_h: f32,
) {
	let id = view.id;
	let in_sel = if let Some(anchor) = view.linear_sel_anchor
		&& line.ea != 0
		&& view.cursor_ea != 0
	{
		let lo = anchor.min(view.cursor_ea);
		let hi = anchor.max(view.cursor_ea);
		line.ea >= lo && line.ea <= hi
	} else {
		row_idx == view.linear.selected_row
	};
	let is_cur = line.ea != 0 && line.ea == view.cursor_ea;
	let kind_cls = row_kind_class(line.kind);
	let addr_kind_cls = addr_kind_class(line.kind);
	let (seg_prefix, ea_hex) = split_row_addr(&line.seg, line.ea, view.meta.bitness);
	let flow = flow_indicator(line);

	let r = ui!(ui, parent =>
		<div
			class="da-row"
			class={kind_cls}
			class:is-selected={in_sel}
			class:is-cur={is_cur}
			class:is-patched={line.patched}
		>
			<span class="da-addr" class={addr_kind_cls}>
				<span class="da-addr-seg">{seg_prefix}</span>
				{ea_hex}
			</span>
			<span ref=bytes_slot class="da-bytes" class:is-patched={line.patched}/>
			<span
				class="da-flow"
				class:is-call={flow.is_call}
				class:is-cond={flow.is_cond}
				class:is-down={flow.is_down}
				class:is-up={flow.is_up}
				class:is-loop={flow.is_loop}
				class:is-target={flow.is_target}
			>{flow.glyph}</span>
			<span ref=body class="da-code"/>
			<span ref=tail class="da-row-tail"/>
		</div>
	);

	let mut row_style = InlineStyle::new().with(Property::Height, Length::Px(row_h));
	if let Some(rgb) = line.color {
		row_style = row_style.with(Property::BackgroundColor, Rgba::from_u32(rgb).with_alpha(0.14));
	}
	ui.set_style(r.root, row_style);

	if show_bytes {
		if !line.bytes.is_empty() {
			ui.set_text(r.bytes_slot, &line.bytes);
		}
	} else {
		ui.toggle_class(r.bytes_slot, "hidden", true);
	}

	let line_text = format_line_text(line, view);
	let bytes_hex = line.bytes.clone();

	// Render tokens (or structured fallback when a header/label/folded row
	// carries none).
	if !line.tokens.is_empty() {
		for tok in &line.tokens {
			mount_token(ui, r.body, id, row_idx, line.ea, &line_text, &bytes_hex, tok, view);
		}
	} else {
		mount_fallback_body(ui, r.body, line, view);
	}

	// Inline comment at trailing edge.
	if let Some(comment) = &line.comment
		&& !comment.is_empty()
	{
		let text = if comment.starts_with(';') {
			comment.clone()
		} else {
			format!("; {comment}")
		};
		ui!(ui, r.tail => <span class="da-comment">{text}</span>);
	}

	// Clickable quiet xref count indicator.
	if line.xref_count > 0 {
		let label = format!("← {}", line.xref_count);
		let tip = if line.xref_count == 1 {
			String::from("1 cross-reference (X)")
		} else {
			format!("{} cross-references (X)", line.xref_count)
		};
		let ea = line.ea;
		let badge = ui!(ui, r.tail =>
			<button class="da-xref-badge" title={tip.clone()} aria-label={tip}>{label}</button>
		)
		.root;
		ui.on(badge, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			super::open_xrefs_modal(app, id, ea, false);
		});
	}

	// Row selection (with Shift range selection) & EA sync on click.
	let row_ea = line.ea;
	ui.on(r.root, EventKind::Click, move |app: &mut Tern, ev| {
		select_row_and_sync(app, id, row_idx, row_ea, None, None, true, ev.mods.shift, false);
	});

	// Right-click context menu on row.
	let row_line_text = line_text;
	let row_bytes_hex = bytes_hex;
	let row_target = line
		.branch_to
		.or_else(|| line.tokens.iter().find_map(|t| t.target));
	ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
		if ev.button != PointerButton::Secondary {
			return;
		}
		ev.stop();
		ev.prevent();
		select_row_and_sync(app, id, row_idx, row_ea, None, None, false, false, true);
		super::menus::disasm_row(
			app,
			id,
			ev.x,
			ev.y,
			row_ea,
			&row_line_text,
			&row_bytes_hex,
			None,
			row_target,
			None,
		);
	});

	// Double-click jumps to intra-function branch/call or label/data target.
	if let Some(target_ea) = row_target {
		ui.on(r.root, EventKind::DblClick, move |app: &mut Tern, _| {
			super::jump_to(app, id, target_ea);
		});
	}
}

#[allow(clippy::too_many_arguments)]
fn mount_token(
	ui: &mut Ui<Tern>,
	parent: NodeId,
	id: u64,
	row_idx: u64,
	row_ea: u64,
	line_text: &str,
	bytes_hex: &str,
	tok: &Token,
	view: &DisasmView,
) {
	let is_active_hl = tok
		.ident
		.as_deref()
		.is_some_and(|ident| view.linear.highlight.as_deref() == Some(ident));
	let is_locked_hl = tok
		.ident
		.as_deref()
		.is_some_and(|ident| view.linear.locked_highlights.iter().any(|l| l == ident));
	let is_hl = is_active_hl || is_locked_hl;
	let tok_cls = token_kind_class(tok.kind);

	let span = ui!(ui, parent =>
		<span
			class="da-tok"
			class={tok_cls}
			class:is-hl={is_hl}
			class:is-hl-lock={is_locked_hl}
			class:is-target={tok.target.is_some()}
		>{tok.text.clone()}</span>
	)
	.root;

	if let Some(op_idx) = tok.op_index {
		ui.set_attr(span, "data-op-idx", op_idx.to_string());
	}

	let op_index = tok.op_index;
	let tok_text = tok.text.clone();
	let tok_target = tok.target;
	let tok_ident = tok.ident.clone();

	if tok.ident.is_some() || op_index.is_some() || !tok_text.trim().is_empty() {
		let click_ident = tok_ident.clone();
		ui.on(span, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			select_row_and_sync(
				app,
				id,
				row_idx,
				row_ea,
				click_ident.clone(),
				op_index,
				click_ident.is_none(),
				ev.mods.shift,
				false,
			);
		});
	}

	// Right-click context menu on token (records exact clicked operand index).
	let ctx_line_text = line_text.to_owned();
	let ctx_bytes_hex = bytes_hex.to_owned();
	ui.on(span, EventKind::PointerDown, move |app: &mut Tern, ev| {
		if ev.button != PointerButton::Secondary {
			return;
		}
		ev.stop();
		ev.prevent();
		select_row_and_sync(
			app,
			id,
			row_idx,
			row_ea,
			tok_ident.clone(),
			op_index,
			false,
			false,
			true,
		);
		super::menus::disasm_row(
			app,
			id,
			ev.x,
			ev.y,
			row_ea,
			&ctx_line_text,
			&ctx_bytes_hex,
			Some(tok_text.as_str()),
			tok_target,
			tok_ident.as_deref(),
		);
	});

	if let Some(target_ea) = tok.target {
		ui.set_attr(span, "title", format!("Double-click to jump to {}", view.fmt_ea(target_ea)));
		ui.on(span, EventKind::DblClick, move |app: &mut Tern, ev| {
			ev.stop();
			super::jump_to(app, id, target_ea);
		});
	}
}

fn mount_fallback_body(ui: &mut Ui<Tern>, parent: NodeId, line: &DisasmLine, view: &DisasmView) {
	match line.kind {
		LinearRowKind::SegmentHeader => {
			let range = view
				.linear
				.metrics
				.segments
				.iter()
				.find(|s| s.name == line.seg)
				.map_or_else(
					|| {
						if line.seg.is_empty() {
							view.fmt_ea(line.ea)
						} else {
							format!("{}  {}", line.seg, view.fmt_ea(line.ea))
						}
					},
					|s| format!("{}  {}..{}", s.name, view.fmt_ea(s.start_ea), view.fmt_ea(s.end_ea)),
				);
			ui!(ui, parent => <span class="da-tok da-tok-dir">{range}</span>);
		},
		LinearRowKind::FunctionHeader => {
			let name = line
				.label
				.clone()
				.unwrap_or_else(|| format!("sub_{:x}", line.ea));
			ui!(ui, parent => <span class="da-tok da-tok-sym">{name}</span>);
		},
		LinearRowKind::Label => {
			let label = match &line.label {
				Some(lbl) if lbl.ends_with(':') => lbl.clone(),
				Some(lbl) => format!("{lbl}:"),
				None => format!("loc_{:x}:", line.ea),
			};
			ui!(ui, parent => <span class="da-tok da-tok-label">{label}</span>);
		},
		LinearRowKind::Folded => {
			let text = format!("… 0x{:x} bytes unexplored", line.size);
			ui!(ui, parent => <span class="da-tok da-tok-comment">{text}</span>);
		},
		LinearRowKind::Blank => {},
		LinearRowKind::Anterior
		| LinearRowKind::Posterior
		| LinearRowKind::Instruction
		| LinearRowKind::Data => {
			if let Some(lbl) = &line.label {
				ui!(ui, parent => <span class="da-tok da-tok-plain">{lbl.clone()}</span>);
			}
		},
	}
}

fn mount_loading_row(
	ui: &mut Ui<Tern>,
	parent: NodeId,
	row_idx: u64,
	view: &DisasmView,
	show_bytes: bool,
	row_h: f32,
) {
	let seg_prefix = view
		.linear
		.metrics
		.segments
		.iter()
		.find(|s| row_idx >= s.start_row && row_idx < s.start_row.saturating_add(s.row_count))
		.map_or_else(String::new, |s| format!("{}:", s.name));

	let r = ui!(ui, parent =>
		<div class="da-row da-row-loading">
			<span class="da-addr">
				<span class="da-addr-seg">{seg_prefix}</span>
				{"0x…"}
			</span>
			<span ref=bytes_slot class="da-bytes"/>
			<span class="da-flow"/>
			<span class="da-code"><span class="da-tok da-tok-comment">{"loading…"}</span></span>
			<span class="da-row-tail"/>
		</div>
	);
	ui.style(r.root).set(Property::Height, Length::Px(row_h));
	if !show_bytes {
		ui.toggle_class(r.bytes_slot, "hidden", true);
	}
}

#[allow(clippy::too_many_arguments)]
fn select_row_and_sync(
	app: &mut Tern,
	id: u64,
	row_idx: u64,
	row_ea: u64,
	highlight_ident: Option<String>,
	op_index: Option<u8>,
	clear_if_none: bool,
	extend_sel: bool,
	preserve_sel_if_inside: bool,
) {
	let should_clear = if let Some(view) = app.stage.disasm_mut(id) {
		let prev_ea = view.cursor_ea;
		view.linear.selected_row = row_idx;
		view.hovered_op_index = op_index;

		if extend_sel {
			if view.linear_sel_anchor.is_none() {
				let anchor = if prev_ea != 0 { prev_ea } else { row_ea };
				if anchor != 0 {
					view.linear_sel_anchor = Some(anchor);
				}
			}
		} else if preserve_sel_if_inside {
			let in_existing = view.linear_sel_anchor.is_some_and(|anchor| {
				row_ea != 0
					&& prev_ea != 0
					&& row_ea >= anchor.min(prev_ea)
					&& row_ea <= anchor.max(prev_ea)
			});
			if !in_existing {
				view.linear_sel_anchor = None;
			}
		} else {
			view.linear_sel_anchor = None;
		}

		let focus_target = view.linear.root.unwrap_or(view.root);
		let had_hl = view.linear.highlight.is_some();
		app.ui.focus(focus_target);
		clear_if_none && had_hl
	} else {
		return;
	};

	if let Some(ident) = highlight_ident {
		super::set_highlight(app, id, Some(ident));
	} else if should_clear {
		super::set_highlight(app, id, None);
	}

	if row_ea != 0 {
		super::sync_ea(app, id, row_ea);
	} else {
		app.render();
	}
}

// ---------------------------------------------------------------------------
// Scrollbar, breadcrumb, hashing, and formatting helpers
// ---------------------------------------------------------------------------

fn open_surface_picker(app: &mut Tern, id: u64, x: f32, y: f32) {
	let in_split_slot = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.is_some_and(|b| b.split_open && b.split_surface == StageSurface::Linear);
	let items: Vec<MenuItem<Tern>> = StageSurface::ALL
		.into_iter()
		.map(|surface| {
			let is_cur = surface == StageSurface::Linear;
			let mut item = MenuItem::new(surface.label()).checked(is_cur);
			item = item.on_click(move |app: &mut Tern| {
				if in_split_slot {
					super::set_split_surface(app, id, surface);
				} else {
					super::set_primary_surface(app, id, surface);
				}
			});
			item
		})
		.collect();
	view_menus::open_at(app, x, y, items);
}

fn format_breadcrumb(view: &DisasmView) -> String {
	let seg = view
		.sidebar
		.segments
		.iter()
		.find(|s| view.cursor_ea >= s.start_ea && view.cursor_ea < s.end_ea)
		.map(|s| s.name.as_str())
		.filter(|s| !s.is_empty());
	let func = view
		.inspector
		.ea_info
		.as_ref()
		.and_then(|i| i.func_name.as_deref())
		.filter(|s| !s.is_empty())
		.or_else(|| {
			view.current_func_ea.and_then(|fea| {
				view
					.sidebar
					.functions
					.iter()
					.find(|f| f.ea == fea)
					.map(|f| f.name.as_str())
			})
		});
	match (seg, func) {
		(Some(s), Some(f)) => format!("{s} › {f}"),
		(Some(s), None) => s.to_owned(),
		(None, Some(f)) => f.to_owned(),
		(None, None) => String::from("Disassembly"),
	}
}

fn sync_scrollbar(
	ui: &mut Ui<Tern>,
	rail: NodeId,
	thumb: NodeId,
	viewport_h: f32,
	row_h: f32,
	total_rows: u64,
	top_row: f64,
) {
	let max_top = max_top_row(total_rows);
	if total_rows <= 1 {
		ui.toggle_class(rail, "is-empty", true);
		ui.style(thumb)
			.set(Property::Top, Length::Px(0.0))
			.set(Property::Height, Length::Px(0.0));
		ui.set_attr(rail, "aria-valuenow", "0");
		return;
	}
	ui.toggle_class(rail, "is-empty", false);

	let track_h = viewport_h.max(MIN_THUMB_H);
	let vis_rows = f64::from((viewport_h / row_h).max(1.0));
	let ratio = (vis_rows / total_rows as f64).clamp(0.0, 1.0);
	let thumb_h = ((ratio as f32) * track_h).clamp(MIN_THUMB_H, track_h);
	let frac = if max_top > 0.0 {
		(top_row / max_top).clamp(0.0, 1.0)
	} else {
		0.0
	};
	let thumb_top = (frac as f32) * (track_h - thumb_h).max(0.0);

	ui.style(thumb)
		.set(Property::Top, Length::Px(thumb_top))
		.set(Property::Height, Length::Px(thumb_h));
	ui.set_attr(rail, "aria-valuenow", format!("{}", (frac * 100.0).round() as u32));
}

fn hash_visible_window(
	linear: &LinearState,
	first_row: u64,
	visible_count: usize,
	total_rows: u64,
) -> u64 {
	let mut h = stencil_hash::hasher();
	let end = first_row
		.saturating_add(visible_count as u64)
		.min(total_rows);
	for idx in first_row..end {
		if let Some(line) = linear.row(idx) {
			1u8.hash(&mut h);
			line.row_idx.hash(&mut h);
			line.ea.hash(&mut h);
			line.seg.hash(&mut h);
			(line.kind as u8).hash(&mut h);
			line.bytes.hash(&mut h);
			line.size.hash(&mut h);
			line.label.hash(&mut h);
			line.comment.hash(&mut h);
			line.xref_count.hash(&mut h);
			line.branch_to.hash(&mut h);
			line.is_cond.hash(&mut h);
			line.is_call.hash(&mut h);
			line.patched.hash(&mut h);
			line.color.hash(&mut h);
			line.tokens.len().hash(&mut h);
			for tok in &line.tokens {
				tok.text.hash(&mut h);
				tok.kind.hash(&mut h);
				tok.target.hash(&mut h);
				tok.ident.hash(&mut h);
				tok.op_index.hash(&mut h);
			}
		} else {
			0u8.hash(&mut h);
			idx.hash(&mut h);
		}
	}
	h.finish()
}

const fn row_kind_class(kind: LinearRowKind) -> &'static str {
	match kind {
		LinearRowKind::SegmentHeader => "da-row-seg",
		LinearRowKind::FunctionHeader => "da-row-func",
		LinearRowKind::Anterior | LinearRowKind::Posterior => "da-row-comment",
		LinearRowKind::Label => "da-row-label",
		LinearRowKind::Instruction => "da-row-insn",
		LinearRowKind::Data => "da-row-data",
		LinearRowKind::Folded => "da-row-folded",
		LinearRowKind::Blank => "da-row-blank",
	}
}

const fn addr_kind_class(kind: LinearRowKind) -> &'static str {
	match kind {
		LinearRowKind::Instruction | LinearRowKind::FunctionHeader => "da-addr-code",
		LinearRowKind::Data | LinearRowKind::Folded => "da-addr-data",
		LinearRowKind::Label
		| LinearRowKind::SegmentHeader
		| LinearRowKind::Anterior
		| LinearRowKind::Posterior
		| LinearRowKind::Blank => "da-addr-label",
	}
}

const fn token_kind_class(kind: TokenKind) -> &'static str {
	match kind {
		TokenKind::Plain => "da-tok-plain",
		TokenKind::Mnemonic => "da-tok-mnemonic",
		TokenKind::BranchMnemonic => "da-tok-branch",
		TokenKind::Register => "da-tok-reg",
		TokenKind::Immediate => "da-tok-imm",
		TokenKind::Address => "da-tok-addr",
		TokenKind::Symbol => "da-tok-sym",
		TokenKind::Import => "da-tok-import",
		TokenKind::StringLit => "da-tok-str",
		TokenKind::Variable => "da-tok-var",
		TokenKind::Keyword => "da-tok-kw",
		TokenKind::TypeName => "da-tok-type",
		TokenKind::Field => "da-tok-field",
		TokenKind::Comment => "da-tok-comment",
		TokenKind::Label => "da-tok-label",
		TokenKind::Directive => "da-tok-dir",
		TokenKind::Punctuation => "da-tok-punct",
	}
}

#[derive(Clone, Copy)]
struct FlowIndicator {
	glyph:     &'static str,
	is_call:   bool,
	is_cond:   bool,
	is_down:   bool,
	is_up:     bool,
	is_loop:   bool,
	is_target: bool,
}

impl FlowIndicator {
	const EMPTY: Self = Self {
		glyph:     "",
		is_call:   false,
		is_cond:   false,
		is_down:   false,
		is_up:     false,
		is_loop:   false,
		is_target: false,
	};
}

const fn flow_indicator(line: &DisasmLine) -> FlowIndicator {
	if line.is_call {
		return FlowIndicator { glyph: "→", is_call: true, ..FlowIndicator::EMPTY };
	}
	if let Some(target) = line.branch_to {
		return if target > line.ea {
			FlowIndicator {
				glyph: "↓", is_down: true, is_cond: line.is_cond, ..FlowIndicator::EMPTY
			}
		} else if target < line.ea {
			FlowIndicator { glyph: "↑", is_up: true, is_cond: line.is_cond, ..FlowIndicator::EMPTY }
		} else {
			FlowIndicator { glyph: "↺", is_loop: true, ..FlowIndicator::EMPTY }
		};
	}
	if line.xref_count > 0
		&& matches!(line.kind, LinearRowKind::Label | LinearRowKind::FunctionHeader)
	{
		return FlowIndicator { glyph: "├", is_target: true, ..FlowIndicator::EMPTY };
	}
	FlowIndicator::EMPTY
}

fn format_line_text(line: &DisasmLine, view: &DisasmView) -> String {
	let mut out = String::new();
	if !line.tokens.is_empty() {
		for tok in &line.tokens {
			out.push_str(&tok.text);
		}
	} else {
		match line.kind {
			LinearRowKind::SegmentHeader => {
				if line.seg.is_empty() {
					out.push_str(&view.fmt_ea(line.ea));
				} else {
					out.push_str(&format!("{} {}", line.seg, view.fmt_ea(line.ea)));
				}
			},
			LinearRowKind::FunctionHeader => {
				if let Some(lbl) = &line.label {
					out.push_str(lbl);
				} else {
					out.push_str(&format!("sub_{:x}", line.ea));
				}
			},
			LinearRowKind::Label => {
				if let Some(lbl) = &line.label {
					out.push_str(lbl);
				} else {
					out.push_str(&format!("loc_{:x}:", line.ea));
				}
			},
			LinearRowKind::Folded => {
				out.push_str(&format!("… 0x{:x} bytes unexplored", line.size));
			},
			_ => {
				if let Some(lbl) = &line.label {
					out.push_str(lbl);
				}
			},
		}
	}
	if let Some(comment) = &line.comment
		&& !comment.is_empty()
	{
		if !out.is_empty() {
			out.push(' ');
		}
		if comment.starts_with(';') {
			out.push_str(comment);
		} else {
			out.push_str("; ");
			out.push_str(comment);
		}
	}
	out
}

fn split_row_addr(seg: &str, ea: u64, bitness: u32) -> (String, String) {
	let hex = if bitness > 0 && bitness <= 32 {
		format!("{ea:08x}")
	} else {
		format!("{ea:016x}")
	};
	let prefix = if seg.is_empty() {
		String::new()
	} else {
		format!("{seg}:")
	};
	(prefix, hex)
}

fn format_row_addr(seg: &str, ea: u64, bitness: u32) -> String {
	let (prefix, hex) = split_row_addr(seg, ea, bitness);
	format!("{prefix}{hex}")
}

const fn effective_row_height(state: &LinearState) -> f32 {
	if state.row_height > 4.0 {
		state.row_height
	} else {
		DEFAULT_ROW_HEIGHT
	}
}

const fn effective_viewport_h(state: &LinearState) -> f32 {
	if state.viewport_h > 1.0 {
		state.viewport_h
	} else {
		DEFAULT_VIEWPORT_H
	}
}

const fn max_top_row(total_rows: u64) -> f64 {
	total_rows.saturating_sub(1) as f64
}

fn visible_row_count(viewport_h: f32, row_h: f32) -> usize {
	((viewport_h / row_h).ceil() as usize)
		.saturating_add(OVERSCAN_ROWS)
		.max(8)
}
