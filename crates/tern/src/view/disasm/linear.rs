//! Infinite-scroll Linear Disassembly surface for Tern's `DisasmBlock`.
//!
//! Renders a virtualized viewport over millions of virtual rows
//! (`LinearMetrics::total_rows`) by mounting only the visible slice
//! (`~(viewport_h / row_height) + 2` rows) inside a sub-row translated
//! `.da-linear-rows` layer, paired with an interactive `.da-linear-scroll`
//! scrollbar track (`role="scrollbar"`).

use std::hash::{Hash as _, Hasher as _};

use stencil_disasm::{DisasmLine, LinearRowKind, Token, TokenKind};
use stencil_ui::{
	EventKind, NodeId, PointerButton, Ui,
	css::{Length, Property, TransformFn},
	ui,
};

use super::{DisasmView, LINEAR_PAGE_ROWS, LinearState};
use crate::{session::disasm::DisasmBlock, view::Tern};

/// Default row height in local CSS px when none is configured.
const DEFAULT_ROW_HEIGHT: f32 = 19.0;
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
	rows_layer:       NodeId,
	thumb:            NodeId,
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
	show_bytes:        bool,
	bitness:           u32,
	highlight:         Option<String>,
	locked_highlights: Vec<String>,
	content_hash:      u64,
}

/// Mounts the infinite-scroll linear disassembly surface under `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64, state: &mut LinearState) {
	let r = ui!(ui, parent =>
		<div class="da-linear">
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
	);

	state.root = Some(r.root);
	state.canvas = Some(r.list);
	state.rail = Some(r.rail);
	if state.row_height <= 4.0 {
		state.row_height = DEFAULT_ROW_HEIGHT;
	}

	ui.set_state(r.root, LinearDom {
		rows_layer:       r.rows_layer,
		thumb:            r.thumb,
		dragging_thumb:   false,
		drag_grab_offset: 0.0,
		last_sig:         None,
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

	let Some((rows_layer, thumb, prev_sig)) = ui
		.state::<LinearDom>(root)
		.map(|d| (d.rows_layer, d.thumb, d.last_sig.clone()))
	else {
		return;
	};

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
	let is_selected = row_idx == view.linear.selected_row;
	let is_cur = line.ea != 0 && line.ea == view.cursor_ea;
	let row_cls = row_class(line, is_selected, is_cur);
	let addr_text = format_row_addr(&line.seg, line.ea, view.meta.bitness);
	let (flow_glyph, flow_cls) = flow_indicator(line);

	let r = ui!(ui, parent =>
		<div class={row_cls.as_str()}>
			<span class="da-addr">{addr_text}</span>
			<span ref=bytes_slot class={if line.patched { "da-bytes is-patched" } else { "da-bytes" }}/>
			<span class={flow_cls}>{flow_glyph}</span>
			<span ref=body class="da-code"/>
			<span ref=tail class="da-row-tail"/>
		</div>
	);
	ui.style(r.root).set(Property::Height, Length::Px(row_h));

	if show_bytes {
		if !line.bytes.is_empty() {
			ui.set_text(r.bytes_slot, &line.bytes);
		}
	} else {
		ui.toggle_class(r.bytes_slot, "hidden", true);
	}

	// Render tokens (or structured fallback when a header/label/folded row
	// carries none).
	if !line.tokens.is_empty() {
		for tok in &line.tokens {
			mount_token(ui, r.body, id, row_idx, line.ea, tok, view);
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

	// Clickable xref count badge.
	if line.xref_count > 0 {
		let label = if line.xref_count == 1 {
			String::from("1 xref")
		} else {
			format!("{} xrefs", line.xref_count)
		};
		let ea = line.ea;
		let badge = ui!(ui, r.tail =>
			<button class="da-xref-badge" title="Show cross-references (X)">{label}</button>
		)
		.root;
		ui.on(badge, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			super::open_xrefs_modal(app, id, ea, false);
		});
	}

	// Row selection & EA sync on click.
	let row_ea = line.ea;
	ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
		select_row_and_sync(app, id, row_idx, row_ea, None, true);
	});

	// Double-click jumps to intra-function branch/call target.
	if let Some(target_ea) = line.branch_to {
		ui.on(r.root, EventKind::DblClick, move |app: &mut Tern, _| {
			super::jump_to(app, id, target_ea);
		});
	}
}

fn mount_token(
	ui: &mut Ui<Tern>,
	parent: NodeId,
	id: u64,
	row_idx: u64,
	row_ea: u64,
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

	let mut cls = String::from(token_kind_class(tok.kind));
	if is_hl {
		cls.push_str(" is-hl");
	}
	if is_locked_hl {
		cls.push_str(" is-hl-lock");
	}
	if tok.target.is_some() {
		cls.push_str(" is-target");
	}

	let span = ui!(ui, parent => <span class={cls.as_str()}>{tok.text.clone()}</span>).root;

	if let Some(ident) = tok.ident.clone() {
		ui.on(span, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			select_row_and_sync(app, id, row_idx, row_ea, Some(ident.clone()), false);
		});
	}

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
		.map_or_else(|| String::from("0x…"), |s| format!("{}:0x…", s.name));

	let r = ui!(ui, parent =>
		<div class="da-row da-row-loading">
			<span class="da-addr">{seg_prefix}</span>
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

fn select_row_and_sync(
	app: &mut Tern,
	id: u64,
	row_idx: u64,
	row_ea: u64,
	highlight_ident: Option<String>,
	clear_if_none: bool,
) {
	let should_clear = if let Some(view) = app.stage.disasm_mut(id) {
		view.linear.selected_row = row_idx;
		let root = view.root;
		let had_hl = view.linear.highlight.is_some();
		app.ui.focus(root);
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
// Scrollbar, hashing, and formatting helpers
// ---------------------------------------------------------------------------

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
			line.tokens.len().hash(&mut h);
			for tok in &line.tokens {
				tok.text.hash(&mut h);
				tok.kind.hash(&mut h);
				tok.target.hash(&mut h);
				tok.ident.hash(&mut h);
			}
		} else {
			0u8.hash(&mut h);
			idx.hash(&mut h);
		}
	}
	h.finish()
}

fn row_class(line: &DisasmLine, is_selected: bool, is_cur: bool) -> String {
	let kind_cls = match line.kind {
		LinearRowKind::SegmentHeader => "da-row da-row-seg",
		LinearRowKind::FunctionHeader => "da-row da-row-func",
		LinearRowKind::Anterior | LinearRowKind::Posterior => "da-row da-row-comment",
		LinearRowKind::Label => "da-row da-row-label",
		LinearRowKind::Instruction => "da-row da-row-insn",
		LinearRowKind::Data => "da-row da-row-data",
		LinearRowKind::Folded => "da-row da-row-folded",
		LinearRowKind::Blank => "da-row da-row-blank",
	};
	let mut cls = String::from(kind_cls);
	if is_selected {
		cls.push_str(" is-selected");
	}
	if is_cur {
		cls.push_str(" is-cur");
	}
	if line.patched {
		cls.push_str(" is-patched");
	}
	cls
}

const fn token_kind_class(kind: TokenKind) -> &'static str {
	match kind {
		TokenKind::Plain => "da-tok da-tok-plain",
		TokenKind::Mnemonic => "da-tok da-tok-mnemonic",
		TokenKind::BranchMnemonic => "da-tok da-tok-branch",
		TokenKind::Register => "da-tok da-tok-reg",
		TokenKind::Immediate => "da-tok da-tok-imm",
		TokenKind::Address => "da-tok da-tok-addr",
		TokenKind::Symbol => "da-tok da-tok-sym",
		TokenKind::Import => "da-tok da-tok-import",
		TokenKind::StringLit => "da-tok da-tok-str",
		TokenKind::Variable => "da-tok da-tok-var",
		TokenKind::Keyword => "da-tok da-tok-kw",
		TokenKind::TypeName => "da-tok da-tok-type",
		TokenKind::Field => "da-tok da-tok-field",
		TokenKind::Comment => "da-tok da-tok-comment",
		TokenKind::Label => "da-tok da-tok-label",
		TokenKind::Directive => "da-tok da-tok-dir",
		TokenKind::Punctuation => "da-tok da-tok-punct",
	}
}

const fn flow_indicator(line: &DisasmLine) -> (&'static str, &'static str) {
	if line.is_call {
		return ("→", "da-flow is-call");
	}
	if let Some(target) = line.branch_to {
		return if target > line.ea {
			if line.is_cond {
				("↓", "da-flow is-down is-cond")
			} else {
				("↓", "da-flow is-down")
			}
		} else if target < line.ea {
			if line.is_cond {
				("↑", "da-flow is-up is-cond")
			} else {
				("↑", "da-flow is-up")
			}
		} else {
			("↺", "da-flow is-loop")
		};
	}
	if line.xref_count > 0
		&& matches!(line.kind, LinearRowKind::Label | LinearRowKind::FunctionHeader)
	{
		return ("├", "da-flow is-target");
	}
	("", "da-flow")
}

fn format_row_addr(seg: &str, ea: u64, bitness: u32) -> String {
	let hex = if bitness > 0 && bitness <= 32 {
		format!("{ea:08x}")
	} else {
		format!("{ea:016x}")
	};
	if seg.is_empty() {
		hex
	} else {
		format!("{seg}:{hex}")
	}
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
