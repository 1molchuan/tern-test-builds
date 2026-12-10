//! Synchronized Hex View surface for Tern's `DisasmBlock`.
//!
//! Renders a configurable 8 / 16 / 32-bytes-per-row hex + ASCII dump in
//! `--mono` with 1 / 2 / 4 / 8-byte word grouping, little/big-endian display,
//! live `F2` inline hex nibble editing, arrow-key byte navigation, patched-byte
//! highlights, and VA / file-offset display modes.

use std::{
	fmt::Write as _,
	hash::{Hash as _, Hasher as _},
};

use stencil_disasm::{BytesChunk, DisasmOp, PatchedByte, SegmentInfo};
use stencil_hash::HashMap;
use stencil_kit::{MenuItem, ToastLevel};
use stencil_tern_icons::Icon;
use stencil_ui::{
	EventKind, InlineStyle, Key, NodeId, PointerButton, ScrollBlock, Ui,
	css::{Length, Property},
	ui,
};

use super::{ActiveModal, BackendPhase, DisasmView, HexState, PendingKind};
use crate::{
	session::{
		Pane,
		disasm::{DisasmBlock, StageSurface},
	},
	view::{Tern, menus as view_menus},
};

/// Size of each fetched hex memory window in bytes.
const CHUNK_SIZE: u32 = 2048;
/// Byte step when paging up or down on wheel scroll (half-window overlap).
const CHUNK_STEP: u64 = 1024;
/// Maximum hex rows mounted in the DOM at once (keeps rendering 120fps smooth).
const MAX_RENDERED_ROWS: usize = 64;
/// Distance from top/bottom scroll edge (px) that triggers adjacent chunk
/// loading.
const EDGE_THRESHOLD_PX: f32 = 48.0;
/// Maximum bytes prefilled into the Patch Bytes modal from a selection.
const MAX_PATCH_PREFILL: usize = 16;

/// Internal DOM handles and render fingerprint attached to `.da-hex` via
/// `Ui::set_state`.
struct HexDom {
	mode_btn:          NodeId,
	cols_btn:          NodeId,
	group_btn:         NodeId,
	endian_btn:        NodeId,
	edit_btn:          NodeId,
	readout:           NodeId,
	addr_col_hdr:      NodeId,
	hex_col_hdr:       NodeId,
	ascii_col_hdr:     NodeId,
	close_btn:         NodeId,
	last_sig:          Option<HexRenderSig>,
	last_cursor_ea:    u64,
	last_requested_ea: Option<u64>,
	last_chunk_ea:     u64,
}

/// Fingerprint of the last rendered hex viewport to skip redundant DOM
/// rebuilds.
#[derive(Clone, PartialEq, Eq)]
struct HexRenderSig {
	rev:             u64,
	cursor_ea:       u64,
	file_offsets:    bool,
	selection:       Option<(u64, u64)>,
	bitness:         u32,
	chunk_ea:        u64,
	chunk_len:       usize,
	chunk_fo:        Option<u64>,
	hex_cols:        u8,
	hex_group:       u8,
	hex_big_endian:  bool,
	hex_editing:     bool,
	hex_edit_nibble: Option<u8>,
	patches_hash:    u64,
}

/// Mounts the synchronized hex view surface under `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64, state: &mut HexState) {
	let r = ui!(ui, parent =>
		<div class="da-hex" tabindex="0" aria-label="Hex View">
			<header class="da-hex-head" role="toolbar" aria-label="Hex view controls">
				<button
					ref=title_btn
					class="da-pane-title da-pane-switcher"
					aria-haspopup="menu"
					title="Switch surface in this pane"
				>
					<span class="da-pane-title-lbl">{"Hex"}</span>
					<span class="da-pane-chev" aria-hidden="true">{"▾"}</span>
				</button>
				<span ref=readout class="da-hex-readout">{"—"}</span>
				<span class="da-hex-spacer"/>
				<button
					ref=mode_btn
					class="btn sm quiet da-pane-act da-pane-toggle da-hex-mode"
					aria-pressed="false"
					title="Toggle between virtual addresses and file offsets"
				>{"VA"}</button>
				<button
					ref=cols_btn
					class="btn sm quiet da-pane-act"
					title="Cycle bytes per row (8B / 16B / 32B)"
				>{"16B"}</button>
				<button
					ref=group_btn
					class="btn sm quiet da-pane-act da-pane-toggle"
					title="Cycle byte grouping (1 / 2 / 4 / 8-byte words; keys 1/2/4/8)"
				>{"×1"}</button>
				<button
					ref=endian_btn
					class="btn sm quiet da-pane-act da-pane-toggle hidden"
					aria-pressed="false"
					title="Toggle little-endian / big-endian word display"
				>{"LE"}</button>
				<button
					ref=edit_btn
					class="btn sm quiet da-pane-act da-pane-toggle"
					aria-pressed="false"
					title="Toggle live inline hex editing (F2)"
				>{"F2"}</button>
				<button
					ref=patch_btn
					class="btn sm quiet da-pane-act da-hex-patch"
					title="Patch bytes at the current address"
				>{"Patch"}</button>
				<button
					ref=close_btn
					class="btn sm quiet da-pane-act da-pane-close hidden"
					aria-label="Close split view"
					title="Close split view"
				>
					<i:x/>
				</button>
			</header>
			<div class="da-hex-cols" aria-hidden="true">
				<span ref=addr_col_hdr class="da-hex-col-addr">{"Address"}</span>
				<span ref=hex_col_hdr class="da-hex-col-hex">
					{"00 01 02 03 04 05 06 07  08 09 0a 0b 0c 0d 0e 0f"}
				</span>
				<span ref=ascii_col_hdr class="da-hex-col-ascii">{"ASCII"}</span>
			</div>
			<div ref=body class="da-hex-body"/>
		</div>
	);

	state.root = Some(r.root);
	state.body = Some(r.body);

	ui.set_state(r.root, HexDom {
		mode_btn:          r.mode_btn,
		cols_btn:          r.cols_btn,
		group_btn:         r.group_btn,
		endian_btn:        r.endian_btn,
		edit_btn:          r.edit_btn,
		readout:           r.readout,
		addr_col_hdr:      r.addr_col_hdr,
		hex_col_hdr:       r.hex_col_hdr,
		ascii_col_hdr:     r.ascii_col_hdr,
		close_btn:         r.close_btn,
		last_sig:          None,
		last_cursor_ea:    0,
		last_requested_ea: None,
		last_chunk_ea:     0,
	});

	let title_btn = r.title_btn;
	ui.on(title_btn, EventKind::PointerDown, move |app: &mut Tern, ev| {
		if ev.button != PointerButton::Primary {
			return;
		}
		ev.stop();
		ev.prevent();
		let rect = app.ui.rect(title_btn);
		open_surface_picker(app, id, rect.x, rect.y + rect.h);
	});

	// Toggle VA ↔ File Offset display.
	ui.on(r.mode_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		if let Some(view) = app.stage.disasm_mut(id) {
			view.hex.file_offsets = !view.hex.file_offsets;
			view.hex.rev = view.hex.rev.wrapping_add(1);
		}
		app.render();
	});

	// Cycle column width: 8B -> 16B -> 32B -> 8B.
	ui.on(r.cols_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		if let Some(view) = app.stage.disasm_mut(id) {
			view.hex_cols = match effective_cols(view.hex_cols) {
				8 => 16,
				16 => 32,
				_ => 8,
			};
			view.hex.rev = view.hex.rev.wrapping_add(1);
		}
		app.render();
	});

	// Cycle grouping: 1 -> 2 -> 4 -> 8 -> 1 byte words.
	ui.on(r.group_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		if let Some(view) = app.stage.disasm_mut(id) {
			view.hex_group = match effective_group(view.hex_group, effective_cols(view.hex_cols)) {
				1 => 2,
				2 => 4,
				4 => 8,
				_ => 1,
			};
			view.hex.rev = view.hex.rev.wrapping_add(1);
		}
		app.render();
	});

	// Toggle Little-Endian ↔ Big-Endian word display.
	ui.on(r.endian_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		if let Some(view) = app.stage.disasm_mut(id) {
			view.hex_big_endian = !view.hex_big_endian;
			view.hex.rev = view.hex.rev.wrapping_add(1);
		}
		app.render();
	});

	// Toggle inline hex editing mode (F2).
	ui.on(r.edit_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		toggle_hex_editing(app, id);
	});

	// Open the Patch Bytes modal pre-populated with bytes at cursor/selection.
	ui.on(r.patch_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		let (ea, hex_input) = app
			.stage
			.disasm(id)
			.map_or((0, String::new()), |v| (v.cursor_ea, prefill_patch_hex(v)));
		super::open_modal(app, id, ActiveModal::PatchBytes { ea, hex_input });
	});

	// Close split button.
	ui.on(r.close_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::close_split(app, id);
	});

	// Keyboard navigation, grouping shortcuts (1/2/4/8), and F2 live hex
	// editing.
	ui.on(r.root, EventKind::KeyDown, move |app: &mut Tern, ev| {
		if on_hex_keydown(app, id, ev) {
			ev.stop();
			ev.prevent();
		}
	});

	// Auto-fetch previous/next 2048-byte chunk when wheel scrolling reaches the
	// edges.
	ui.on(r.body, EventKind::Wheel, move |app: &mut Tern, ev| {
		if ev.delta.y.abs() <= f32::EPSILON {
			return;
		}
		on_body_wheel(app, id, ev.delta.y);
	});
}

/// Synchronizes the hex view header, byte rows, ASCII gutter, and selection
/// state.
pub fn sync(ui: &mut Ui<Tern>, view: &mut DisasmView, block: &DisasmBlock) {
	let (Some(root), Some(body)) = (view.hex.root, view.hex.body) else {
		return;
	};

	// In static mode, keep the byte window centered around cursor_ea if it moved
	// outside.
	if view.phase != BackendPhase::Ready && view.cursor_ea != 0 {
		let end_ea = view
			.hex
			.chunk
			.ea
			.saturating_add(view.hex.chunk.bytes.len() as u64);
		let outside = view.hex.chunk.bytes.is_empty()
			|| view.cursor_ea < view.hex.chunk.ea
			|| view.cursor_ea >= end_ea;
		if outside && let Some(chunk) = slice_static_chunk(view, view.cursor_ea & !0xff, CHUNK_SIZE) {
			view.hex.base_ea = chunk.ea;
			view.hex.chunk = chunk;
			view.hex.rev = view.hex.rev.wrapping_add(1);
		}
	}

	let cols = effective_cols(view.hex_cols);
	let group = effective_group(view.hex_group, cols);
	let big_endian = view.hex_big_endian;
	let editing = view.hex_editing;
	let edit_nibble = view.hex_edit_nibble;

	let patches_hash = hash_patches(&view.drawer.patches);
	let sig = HexRenderSig {
		rev: view.hex.rev,
		cursor_ea: view.cursor_ea,
		file_offsets: view.hex.file_offsets,
		selection: view.hex.selection,
		bitness: view.meta.bitness,
		chunk_ea: view.hex.chunk.ea,
		chunk_len: view.hex.chunk.bytes.len(),
		chunk_fo: view.hex.chunk.file_offset,
		hex_cols: cols as u8,
		hex_group: group as u8,
		hex_big_endian: big_endian,
		hex_editing: editing,
		hex_edit_nibble: edit_nibble,
		patches_hash,
	};

	let Some((
		mode_btn,
		cols_btn,
		group_btn,
		endian_btn,
		edit_btn,
		readout,
		addr_col_hdr,
		hex_col_hdr,
		ascii_col_hdr,
		close_btn,
		prev_sig,
		prev_cursor_ea,
	)) = ui.state::<HexDom>(root).map(|d| {
		(
			d.mode_btn,
			d.cols_btn,
			d.group_btn,
			d.endian_btn,
			d.edit_btn,
			d.readout,
			d.addr_col_hdr,
			d.hex_col_hdr,
			d.ascii_col_hdr,
			d.close_btn,
			d.last_sig.clone(),
			d.last_cursor_ea,
		)
	})
	else {
		return;
	};

	// Keep split-pane close action synced with block layout.
	let in_split = block.split_open
		&& (block.primary_surface == StageSurface::Hex || block.split_surface == StageSurface::Hex);
	ui.toggle_class(close_btn, "hidden", !in_split);

	if prev_sig.as_ref() == Some(&sig) && view.hex.rendered_rev == view.hex.rev {
		return;
	}

	if let Some(dom) = ui.state_mut::<HexDom>(root) {
		if dom.last_chunk_ea != view.hex.chunk.ea {
			dom.last_chunk_ea = view.hex.chunk.ea;
			dom.last_requested_ea = None;
		}
		dom.last_sig = Some(sig);
		dom.last_cursor_ea = view.cursor_ea;
	}
	view.hex.rendered_rev = view.hex.rev;

	// Sync sub-header controls and readout.
	let mode_label = if view.hex.file_offsets { "Off" } else { "VA" };
	ui.set_text(mode_btn, mode_label);
	ui.toggle_class(mode_btn, "on", view.hex.file_offsets);
	ui.set_attr(
		mode_btn,
		"aria-pressed",
		if view.hex.file_offsets {
			"true"
		} else {
			"false"
		},
	);

	ui.set_text(cols_btn, &format!("{cols}B"));
	ui.set_text(group_btn, &format!("×{group}"));
	ui.toggle_class(group_btn, "on", group > 1);
	ui.toggle_class(endian_btn, "hidden", group <= 1);
	ui.set_text(endian_btn, if big_endian { "BE" } else { "LE" });
	ui.toggle_class(endian_btn, "on", big_endian);
	ui.set_attr(endian_btn, "aria-pressed", if big_endian { "true" } else { "false" });
	ui.toggle_class(edit_btn, "on", editing);
	ui.set_attr(edit_btn, "aria-pressed", if editing { "true" } else { "false" });
	ui.toggle_class(root, "is-editing", editing);

	ui.set_text(
		addr_col_hdr,
		if view.hex.file_offsets {
			"File Offset"
		} else {
			"Address"
		},
	);
	let col_hdr_text = format_hex_col_header(cols, group, big_endian);
	ui.set_text(hex_col_hdr, &col_hdr_text);
	if cols != 16 {
		let ascii_w = (cols as f32) * 8.5 + 16.0;
		ui.set_style(ascii_col_hdr, InlineStyle::new().with(Property::Width, Length::Px(ascii_w)));
	} else {
		ui.set_style(ascii_col_hdr, InlineStyle::new());
	}

	let readout_text = format_readout(view);
	ui.set_text(readout, &readout_text);

	// Render capped window of hex + ASCII rows.
	let cur_row = render_hex_rows(ui, body, view, cols, group, big_endian);

	// Gently scroll the active cursor row into view when cursor_ea changed.
	if view.cursor_ea != prev_cursor_ea
		&& let Some(row_node) = cur_row
	{
		ui.scroll_into_view_within(row_node, body, ScrollBlock::Nearest);
	}
}

// ---------------------------------------------------------------------------
// Keyboard navigation & F2 inline hex nibble editing
// ---------------------------------------------------------------------------

fn open_surface_picker(app: &mut Tern, id: u64, x: f32, y: f32) {
	let in_split_slot = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.is_some_and(|b| b.split_open && b.split_surface == StageSurface::Hex);
	let items: Vec<MenuItem<Tern>> = StageSurface::ALL
		.into_iter()
		.map(|surface| {
			let is_cur = surface == StageSurface::Hex;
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

fn toggle_hex_editing(app: &mut Tern, id: u64) {
	let (now_editing, focus_node) = if let Some(view) = app.stage.disasm_mut(id) {
		view.hex_editing = !view.hex_editing;
		view.hex_edit_nibble = None;
		view.hex.rev = view.hex.rev.wrapping_add(1);
		(view.hex_editing, view.hex.root.unwrap_or(view.root))
	} else {
		return;
	};
	app.ui.focus(focus_node);
	if now_editing {
		stencil_kit::toast_level(
			&mut app.ui,
			ToastLevel::Info,
			"Hex Edit Mode (F2)",
			"Type hex digits (0-9, A-F) to patch · Esc to exit",
		);
	}
	app.render();
}

fn on_hex_keydown(app: &mut Tern, id: u64, ev: &stencil_ui::Event) -> bool {
	if app
		.stage
		.disasm(id)
		.is_some_and(|v| !matches!(v.modal, ActiveModal::None))
	{
		return false;
	}
	let Some(key_ev) = ev.as_key() else {
		return false;
	};
	let mods = key_ev.mods;
	if mods.primary || mods.alt || mods.secondary {
		return false;
	}

	let key = key_ev.key.lowercase();
	let Some((editing, cols, cursor_ea, min_ea, max_ea)) = app.stage.disasm(id).map(|v| {
		(v.hex_editing, effective_cols(v.hex_cols) as u64, v.cursor_ea, v.meta.min_ea, v.meta.max_ea)
	}) else {
		return false;
	};

	// F2 toggles live hex editing mode.
	if !mods.shift && key == Key::F(2) {
		toggle_hex_editing(app, id);
		return true;
	}

	// Escape cancels active hex edit mode (otherwise bubbles to nav_back).
	if key == Key::Escape {
		if editing {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.hex_editing = false;
				view.hex_edit_nibble = None;
				view.hex.rev = view.hex.rev.wrapping_add(1);
			}
			app.render();
			return true;
		}
		return false;
	}

	// Arrow navigation across bytes and rows.
	let step: Option<i64> = match key {
		Key::Left => Some(-1),
		Key::Right => Some(1),
		Key::Up => Some(-(cols as i64)),
		Key::Down => Some(cols as i64),
		_ => None,
	};
	if let Some(delta) = step {
		let next_ea = step_ea(cursor_ea, delta, min_ea, max_ea);
		if let Some(view) = app.stage.disasm_mut(id) {
			view.hex_edit_nibble = None;
			if mods.shift {
				let anchor = view
					.hex
					.selection
					.map_or(cursor_ea, |(s, e)| if cursor_ea == s { e } else { s });
				view.hex.selection = Some((anchor.min(next_ea), anchor.max(next_ea)));
			} else {
				view.hex.selection = Some((next_ea, next_ea));
			}
			view.hex.rev = view.hex.rev.wrapping_add(1);
		}
		super::sync_ea(app, id, next_ea);
		return true;
	}

	// Live nibble editing when hex_editing is active.
	if editing {
		if key == Key::Backspace {
			let cleared = app
				.stage
				.disasm_mut(id)
				.is_some_and(|v| v.hex_edit_nibble.take().is_some());
			if cleared {
				if let Some(view) = app.stage.disasm_mut(id) {
					view.hex.rev = view.hex.rev.wrapping_add(1);
				}
				app.render();
			}
			return true;
		}
		if let Key::Char(ch) = key
			&& let Some(nibble) = ch.to_digit(16).map(|d| d as u8)
		{
			handle_hex_nibble(app, id, nibble);
			return true;
		}
		return false;
	}

	// Grouping hotkeys 1 / 2 / 4 / 8 when not editing.
	if !mods.shift {
		let new_group = match key {
			Key::Char('1') => Some(1u8),
			Key::Char('2') => Some(2u8),
			Key::Char('4') => Some(4u8),
			Key::Char('8') => Some(8u8),
			_ => None,
		};
		if let Some(g) = new_group {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.hex_group = g;
				view.hex.rev = view.hex.rev.wrapping_add(1);
			}
			app.render();
			return true;
		}
	}

	false
}

fn handle_hex_nibble(app: &mut Tern, id: u64, nibble: u8) {
	let commit = {
		let Some(view) = app.stage.disasm_mut(id) else {
			return;
		};
		if view.cursor_ea == 0 {
			return;
		}
		if let Some(hi) = view.hex_edit_nibble.take() {
			let byte = (hi << 4) | (nibble & 0x0f);
			let ea = view.cursor_ea;
			// Optimistically update the displayed chunk for instant visual
			// feedback.
			if let Some(off) = ea.checked_sub(view.hex.chunk.ea)
				&& let Ok(idx) = usize::try_from(off)
				&& let Some(slot) = view.hex.chunk.bytes.get_mut(idx)
			{
				*slot = byte;
			}
			let next_ea = step_ea(ea, 1, view.meta.min_ea, view.meta.max_ea);
			view.hex.selection = Some((next_ea, next_ea));
			view.hex.rev = view.hex.rev.wrapping_add(1);
			Some((ea, byte, next_ea))
		} else {
			view.hex_edit_nibble = Some(nibble & 0x0f);
			view.hex.rev = view.hex.rev.wrapping_add(1);
			None
		}
	};

	if let Some((ea, byte, next_ea)) = commit {
		super::submit_op(
			app,
			id,
			DisasmOp::PatchBytes { ea, bytes: vec![byte] },
			PendingKind::Mutation,
		);
		super::sync_ea(app, id, next_ea);
	} else {
		app.render();
	}
}

fn step_ea(cur: u64, delta: i64, min_ea: u64, max_ea: u64) -> u64 {
	let mut next = if delta >= 0 {
		cur.saturating_add(delta as u64)
	} else {
		cur.saturating_sub(delta.unsigned_abs())
	};
	if min_ea != 0 && next < min_ea {
		next = min_ea;
	}
	if max_ea > 0 && next >= max_ea {
		next = max_ea.saturating_sub(1);
	}
	next
}

// ---------------------------------------------------------------------------
// Wheel paging & static-mode slicing
// ---------------------------------------------------------------------------

fn on_body_wheel(app: &mut Tern, id: u64, delta_y: f32) {
	let Some((root, body, chunk_ea, chunk_len, min_ea, max_ea, is_ready)) =
		app.stage.disasm(id).and_then(|v| {
			Some((
				v.hex.root?,
				v.hex.body?,
				v.hex.chunk.ea,
				v.hex.chunk.bytes.len() as u64,
				v.meta.min_ea,
				v.meta.max_ea,
				v.phase == BackendPhase::Ready,
			))
		})
	else {
		return;
	};

	let scroll_y = app.ui.node(body).scroll.y;
	let client_h = app.ui.client_size(body).h;
	let scroll_h = app.ui.scroll_size(body).h;
	let max_scroll = (scroll_h - client_h).max(0.0);

	let target_ea = if delta_y < 0.0 && scroll_y <= EDGE_THRESHOLD_PX {
		let floor_ea = min_ea & !0xf;
		let prev = chunk_ea.saturating_sub(CHUNK_STEP).max(floor_ea) & !0xf;
		(prev < chunk_ea).then_some(prev)
	} else if delta_y > 0.0 && scroll_y >= max_scroll - EDGE_THRESHOLD_PX {
		let next = chunk_ea.saturating_add(CHUNK_STEP) & !0xf;
		let within_bounds = max_ea == 0 || next < max_ea;
		(chunk_len > 0 && next > chunk_ea && within_bounds).then_some(next)
	} else {
		None
	};

	let Some(next_ea) = target_ea else {
		return;
	};

	if is_ready {
		let already_requested = app
			.ui
			.state::<HexDom>(root)
			.is_some_and(|d| d.last_requested_ea == Some(next_ea));
		if already_requested {
			return;
		}
		if let Some(dom) = app.ui.state_mut::<HexDom>(root) {
			dom.last_requested_ea = Some(next_ea);
		}
		super::submit_op(
			app,
			id,
			DisasmOp::ReadBytes { ea: next_ea, size: CHUNK_SIZE },
			PendingKind::HexBytes { ea: next_ea },
		);
	} else if let Some(view) = app.stage.disasm_mut(id)
		&& let Some(chunk) = slice_static_chunk(view, next_ea, CHUNK_SIZE)
		&& chunk.ea != view.hex.chunk.ea
	{
		let stepped_down = chunk.ea > view.hex.chunk.ea;
		view.hex.base_ea = chunk.ea;
		view.hex.chunk = chunk;
		view.hex.rev = view.hex.rev.wrapping_add(1);
		// Keep visual continuity across the half-window slide.
		let half_h = (scroll_h * 0.5).max(0.0);
		let new_scroll = if stepped_down {
			(scroll_y - half_h).max(0.0)
		} else {
			scroll_y + half_h
		};
		app.ui.set_scroll(body, 0.0, new_scroll);
		app.render();
	}
}

/// Slices a virtual-address window directly from `view.raw_bytes` in static
/// mode.
fn slice_static_chunk(view: &DisasmView, req_ea: u64, size: u32) -> Option<BytesChunk> {
	let raw = view.raw_bytes.as_deref()?;
	if raw.is_empty() {
		return None;
	}
	let aligned_ea = req_ea & !0xf;
	let file_off = ea_to_file_offset(aligned_ea, &view.sidebar.segments, view.meta.base_ea)
		.unwrap_or_else(|| aligned_ea.saturating_sub(view.meta.base_ea));
	let start = usize::try_from(file_off).ok()?;
	if start >= raw.len() {
		return None;
	}
	let end = start.saturating_add(size as usize).min(raw.len());
	Some(BytesChunk {
		ea:          aligned_ea,
		bytes:       raw[start..end].to_vec(),
		file_offset: Some(file_off),
	})
}

// ---------------------------------------------------------------------------
// Hex + ASCII row rendering
// ---------------------------------------------------------------------------

fn render_hex_rows(
	ui: &mut Ui<Tern>,
	body: NodeId,
	view: &DisasmView,
	cols: usize,
	group: usize,
	big_endian: bool,
) -> Option<NodeId> {
	ui.clear_children(body);

	let chunk = &view.hex.chunk;
	if chunk.bytes.is_empty() {
		ui!(ui, body =>
			<div class="da-hex-empty">{"No bytes loaded at this address"}</div>
		);
		return None;
	}

	let patches: HashMap<u64, &PatchedByte> =
		view.drawer.patches.iter().map(|p| (p.ea, p)).collect();

	let row_stride = cols as u64;
	let chunk_start = chunk.ea;
	let chunk_end = chunk_start.saturating_add(chunk.bytes.len() as u64);
	let avail_first = (chunk_start / row_stride) * row_stride;
	let avail_last = (chunk_end.saturating_sub(1) / row_stride) * row_stride;

	let id = view.id;
	let cursor_ea = view.cursor_ea;
	let sel = view.hex.selection;
	let bitness = view.meta.bitness;
	let file_offsets = view.hex.file_offsets;
	let editing = view.hex_editing;
	let edit_nibble = view.hex_edit_nibble;

	// Cap mounted rows to MAX_RENDERED_ROWS centered around cursor_ea (when
	// inside chunk) so Hex View stays silky smooth at 120fps.
	let total_rows = ((avail_last - avail_first) / row_stride) as usize + 1;
	let (first_row_ea, last_row_ea) = if total_rows <= MAX_RENDERED_ROWS {
		(avail_first, avail_last)
	} else if cursor_ea >= chunk_start && cursor_ea < chunk_end {
		let cur_row = (cursor_ea / row_stride) * row_stride;
		let half = (MAX_RENDERED_ROWS / 2) as u64;
		let max_start = avail_last.saturating_sub((MAX_RENDERED_ROWS as u64 - 1) * row_stride);
		let start = cur_row
			.saturating_sub(half * row_stride)
			.max(avail_first)
			.min(max_start);
		let end = start
			.saturating_add((MAX_RENDERED_ROWS as u64 - 1) * row_stride)
			.min(avail_last);
		(start, end)
	} else {
		let end = avail_first
			.saturating_add((MAX_RENDERED_ROWS as u64 - 1) * row_stride)
			.min(avail_last);
		(avail_first, end)
	};

	let mid_col = cols / 2;
	let ascii_width_override = (cols != 16).then(|| (cols as f32) * 8.5 + 16.0);
	let tight_byte_style = InlineStyle::new()
		.with(Property::PaddingLeft, Length::Px(0.0))
		.with(Property::PaddingRight, Length::Px(0.0));

	let mut cur_row_node = None;
	let mut row_ea = first_row_ea;

	loop {
		let row_end = row_ea.saturating_add(row_stride);
		let row_has_cur = cursor_ea >= row_ea && cursor_ea < row_end;
		let addr_label = format_row_label(view, row_ea, file_offsets, bitness);

		let r = ui!(ui, body =>
			<div class="da-hex-row" class:is-cur-row={row_has_cur}>
				<span class="da-hex-addr">{addr_label}</span>
				<span ref=hex_cells class="da-hex-bytes"/>
				<span ref=ascii_cells class="da-hex-ascii">
					<span class="da-hex-pipe">{"|"}</span>
				</span>
			</div>
		);

		if let Some(w) = ascii_width_override {
			ui.set_style(r.ascii_cells, InlineStyle::new().with(Property::Width, Length::Px(w)));
		}

		if row_has_cur {
			cur_row_node = Some(r.root);
		}

		// Render grouped hex bytes (reversing display order per word for
		// little-endian when group > 1).
		for g_start in (0..cols).step_by(group) {
			if g_start == mid_col && cols >= 8 {
				ui!(ui, r.hex_cells => <span class="da-hex-gap"/>);
			}

			let cell_parent = if group > 1 {
				ui!(ui, r.hex_cells => <span class="da-hex-word"/>).root
			} else {
				r.hex_cells
			};

			for step in 0..group {
				let offset = if group > 1 && !big_endian {
					g_start + (group - 1 - step)
				} else {
					g_start + step
				};
				let byte_ea = row_ea.saturating_add(offset as u64);
				let byte = if byte_ea >= chunk_start && byte_ea < chunk_end {
					chunk.bytes.get((byte_ea - chunk_start) as usize).copied()
				} else {
					None
				};

				let Some(b) = byte else {
					let empty = ui!(ui, cell_parent =>
						<span class="da-hex-b da-hex-byte is-empty">{"  "}</span>
					)
					.root;
					if group > 1 {
						ui.set_style(empty, tight_byte_style.clone());
					}
					continue;
				};

				let patch = patches.get(&byte_ea).copied();
				let is_cur = byte_ea == cursor_ea;
				let is_sel = sel.is_some_and(|(s, e)| byte_ea >= s && byte_ea <= e);
				let is_patched = patch.is_some();
				let is_zero = b == 0;
				let is_editing_cur = is_cur && editing;

				let hex_text = if is_editing_cur && let Some(hi) = edit_nibble {
					format!("{hi:x}_")
				} else {
					format!("{b:02x}")
				};

				let h_node = ui!(ui, cell_parent =>
					<span
						class="da-hex-b da-hex-byte"
						class:is-zero={is_zero}
						class:is-cur={is_cur}
						class:is-sel={is_sel}
						class:is-patched={is_patched}
						class:is-editing={is_editing_cur}
					>{hex_text}</span>
				)
				.root;

				if group > 1 {
					ui.set_style(h_node, tight_byte_style.clone());
				}

				if let Some(p) = patch {
					let tip = format!(
						"Patched @ {}: 0x{:02x} → 0x{:02x}",
						view.fmt_ea(byte_ea),
						p.original,
						p.patched
					);
					ui.set_attr(h_node, "title", tip);
				}

				bind_byte_click(ui, h_node, id, byte_ea);
			}
		}

		// Render ASCII column in ascending address order.
		for col in 0..cols {
			let byte_ea = row_ea.saturating_add(col as u64);
			let byte = if byte_ea >= chunk_start && byte_ea < chunk_end {
				chunk.bytes.get((byte_ea - chunk_start) as usize).copied()
			} else {
				None
			};

			let Some(b) = byte else {
				ui!(ui, r.ascii_cells => <span class="da-hex-ch is-empty">{" "}</span>);
				continue;
			};

			let patch = patches.get(&byte_ea).copied();
			let is_print = (0x20..=0x7e).contains(&b);
			let is_cur = byte_ea == cursor_ea;
			let is_sel = sel.is_some_and(|(s, e)| byte_ea >= s && byte_ea <= e);
			let is_patched = patch.is_some();
			let asc_text = if is_print {
				String::from(b as char)
			} else {
				String::from(".")
			};

			let a_node = ui!(ui, r.ascii_cells =>
				<span
					class="da-hex-ch"
					class:is-printable={is_print}
					class:is-nonprint={!is_print}
					class:is-cur={is_cur}
					class:is-sel={is_sel}
					class:is-patched={is_patched}
					class:is-editing={is_cur && editing}
				>{asc_text}</span>
			)
			.root;

			if let Some(p) = patch {
				let tip = format!(
					"Patched @ {}: 0x{:02x} → 0x{:02x}",
					view.fmt_ea(byte_ea),
					p.original,
					p.patched
				);
				ui.set_attr(a_node, "title", tip);
			}

			bind_byte_click(ui, a_node, id, byte_ea);
		}

		ui!(ui, r.ascii_cells => <span class="da-hex-pipe">{"|"}</span>);

		if row_ea >= last_row_ea {
			break;
		}
		match row_ea.checked_add(row_stride) {
			Some(next) => row_ea = next,
			None => break,
		}
	}

	cur_row_node
}

fn bind_byte_click(ui: &mut Ui<Tern>, node: NodeId, id: u64, byte_ea: u64) {
	ui.on(node, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		let extend = ev.mods.shift;
		let anchor = app.stage.disasm(id).map_or(0, |v| v.cursor_ea);
		if let Some(view) = app.stage.disasm_mut(id) {
			view.hex_edit_nibble = None;
			if extend && anchor != 0 {
				view.hex.selection = Some((anchor.min(byte_ea), anchor.max(byte_ea)));
			} else {
				view.hex.selection = Some((byte_ea, byte_ea));
			}
			view.hex.rev = view.hex.rev.wrapping_add(1);
			let focus_node = view.hex.root.unwrap_or(view.root);
			app.ui.focus(focus_node);
		}
		if extend {
			app.render();
		} else {
			super::sync_ea(app, id, byte_ea);
		}
	});

	ui.on(node, EventKind::PointerDown, move |app: &mut Tern, ev| {
		if ev.button != PointerButton::Secondary {
			return;
		}
		ev.stop();
		ev.prevent();
		let mut moved_cursor = false;
		if let Some(view) = app.stage.disasm_mut(id) {
			view.hex_edit_nibble = None;
			let in_sel = view
				.hex
				.selection
				.is_some_and(|(s, e)| byte_ea >= s && byte_ea <= e);
			if !in_sel {
				view.hex.selection = Some((byte_ea, byte_ea));
				view.hex.rev = view.hex.rev.wrapping_add(1);
				moved_cursor = true;
			}
			let focus_node = view.hex.root.unwrap_or(view.root);
			app.ui.focus(focus_node);
		}
		if moved_cursor {
			super::sync_ea(app, id, byte_ea);
		}
		let (hex_sel, ascii_sel) = app
			.stage
			.disasm(id)
			.map_or_else(|| (String::new(), String::new()), |v| selection_strings(v, byte_ea));
		super::menus::hex_byte(app, id, ev.x, ev.y, byte_ea, &hex_sel, &ascii_sel);
	});
}

// ---------------------------------------------------------------------------
// Formatting, offset mapping & patch prefill helpers
// ---------------------------------------------------------------------------

const fn effective_cols(raw: u8) -> usize {
	match raw {
		8 => 8,
		32 => 32,
		_ => 16,
	}
}

const fn effective_group(raw: u8, cols: usize) -> usize {
	let g = match raw {
		2 => 2,
		4 => 4,
		8 => 8,
		_ => 1,
	};
	if g > cols { cols } else { g }
}

fn format_hex_col_header(cols: usize, group: usize, big_endian: bool) -> String {
	let mid = cols / 2;
	let mut out = String::new();
	for g_start in (0..cols).step_by(group) {
		if g_start > 0 {
			out.push(' ');
		}
		if g_start == mid && cols >= 8 {
			out.push(' ');
		}
		for step in 0..group {
			let off = if group > 1 && !big_endian {
				g_start + (group - 1 - step)
			} else {
				g_start + step
			};
			let _ = write!(out, "{off:02x}");
		}
	}
	out
}

fn selection_strings(view: &DisasmView, fallback_ea: u64) -> (String, String) {
	let (start, count) = match view.hex.selection {
		Some((s, e)) if e >= s => {
			let len = e.saturating_sub(s).saturating_add(1).min(256) as usize;
			(s, len)
		},
		_ => (fallback_ea, 1),
	};
	let mut hex_out = String::new();
	let mut asc_out = String::new();
	for i in 0..count {
		let Some(b) = byte_at(&view.hex.chunk, start.saturating_add(i as u64)) else {
			break;
		};
		if !hex_out.is_empty() {
			hex_out.push(' ');
		}
		let _ = write!(hex_out, "{b:02x}");
		if (0x20..=0x7e).contains(&b) {
			asc_out.push(b as char);
		} else {
			asc_out.push('.');
		}
	}
	(hex_out, asc_out)
}

fn format_row_label(view: &DisasmView, row_ea: u64, file_offsets: bool, bitness: u32) -> String {
	if file_offsets {
		let off = row_file_offset(view, row_ea);
		match off {
			Some(fo) if fo <= u64::from(u32::MAX) => format!("{fo:08x}"),
			Some(fo) => format!("{fo:012x}"),
			None => String::from("--------"),
		}
	} else if bitness > 0 && bitness <= 32 {
		format!("{row_ea:08x}")
	} else {
		format!("{row_ea:016x}")
	}
}

fn format_readout(view: &DisasmView) -> String {
	let ea = view.cursor_ea;
	let mut out = if view.hex.file_offsets {
		match row_file_offset(view, ea) {
			Some(fo) => format!("off 0x{fo:x}  ({})", view.fmt_ea(ea)),
			None => format!("unmapped  ({})", view.fmt_ea(ea)),
		}
	} else {
		view.fmt_ea(ea)
	};

	if view.hex_editing {
		if let Some(hi) = view.hex_edit_nibble {
			let _ = write!(out, "  ·  EDIT [{hi:x}_]");
		} else {
			out.push_str("  ·  EDIT");
		}
	} else if let Some((s, e)) = view.hex.selection
		&& e > s
	{
		let len = e.saturating_sub(s).saturating_add(1);
		let _ = write!(out, "  ·  {}..{} ({len} B)", view.fmt_ea(s), view.fmt_ea(e));
	} else if let Some(b) = byte_at(&view.hex.chunk, ea) {
		let _ = write!(out, "  ·  0x{b:02x} ({b})");
	}

	out
}

fn prefill_patch_hex(view: &DisasmView) -> String {
	let (start, count) = match view.hex.selection {
		Some((s, e)) if e >= s => {
			let len = e
				.saturating_sub(s)
				.saturating_add(1)
				.min(MAX_PATCH_PREFILL as u64) as usize;
			(s, len)
		},
		_ => (view.cursor_ea, 1),
	};
	let mut out = String::new();
	for i in 0..count {
		let Some(b) = byte_at(&view.hex.chunk, start.saturating_add(i as u64)) else {
			break;
		};
		if !out.is_empty() {
			out.push(' ');
		}
		let _ = write!(out, "{b:02x}");
	}
	out
}

fn byte_at(chunk: &BytesChunk, ea: u64) -> Option<u8> {
	let off = ea.checked_sub(chunk.ea)?;
	let idx = usize::try_from(off).ok()?;
	chunk.bytes.get(idx).copied()
}

fn row_file_offset(view: &DisasmView, ea: u64) -> Option<u64> {
	if let Some(chunk_fo) = view.hex.chunk.file_offset
		&& ea >= view.hex.chunk.ea
		&& ea
			< view
				.hex
				.chunk
				.ea
				.saturating_add(view.hex.chunk.bytes.len() as u64)
	{
		return chunk_fo.checked_add(ea - view.hex.chunk.ea);
	}
	ea_to_file_offset(ea, &view.sidebar.segments, view.meta.base_ea)
}

fn ea_to_file_offset(ea: u64, segments: &[SegmentInfo], base_ea: u64) -> Option<u64> {
	for seg in segments {
		if ea >= seg.start_ea && ea < seg.end_ea {
			return seg
				.file_offset
				.and_then(|fo| fo.checked_add(ea - seg.start_ea));
		}
	}
	ea.checked_sub(base_ea)
}

fn hash_patches(patches: &[PatchedByte]) -> u64 {
	let mut h = stencil_hash::hasher();
	patches.len().hash(&mut h);
	for p in patches {
		p.ea.hash(&mut h);
		p.original.hash(&mut h);
		p.patched.hash(&mut h);
	}
	h.finish()
}
