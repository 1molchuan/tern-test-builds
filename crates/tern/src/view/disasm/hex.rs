//! Synchronized Hex View surface for Tern's `DisasmBlock`.
//!
//! Renders a 16-bytes-per-row classic hex + ASCII dump in `--mono`, kept in
//! lockstep with `DisasmView::cursor_ea`, patched bytes, and virtual-address /
//! file-offset display modes. Wheel scrolling near the top or bottom of the
//! loaded [`BytesChunk`] automatically fetches the adjacent 2048-byte window
//! from the active backend worker (or slices `raw_bytes` directly in Tier-0
//! static mode).

use std::{
	fmt::Write as _,
	hash::{Hash as _, Hasher as _},
};

use stencil_disasm::{BytesChunk, DisasmOp, PatchedByte, SegmentInfo};
use stencil_hash::HashMap;
use stencil_ui::{EventKind, NodeId, PointerButton, ScrollBlock, Ui, ui};

use super::{ActiveModal, BackendPhase, DisasmView, HexState, PendingKind};
use crate::{
	session::disasm::{DisasmBlock, PrimaryMode},
	view::Tern,
};

/// Bytes displayed per hex row.
const BYTES_PER_ROW: usize = 16;
/// Size of each fetched hex memory window in bytes.
const CHUNK_SIZE: u32 = 2048;
/// Byte step when paging up or down on wheel scroll (half-window overlap).
const CHUNK_STEP: u64 = 1024;
/// Distance from top/bottom scroll edge (px) that triggers adjacent chunk
/// loading.
const EDGE_THRESHOLD_PX: f32 = 48.0;
/// Maximum bytes prefilled into the Patch Bytes modal from a selection.
const MAX_PATCH_PREFILL: usize = 16;

/// Internal DOM handles and render fingerprint attached to `.da-hex` via
/// `Ui::set_state`.
struct HexDom {
	mode_btn:          NodeId,
	readout:           NodeId,
	addr_col_hdr:      NodeId,
	only_btn:          NodeId,
	swap_btn:          NodeId,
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
	rev:          u64,
	cursor_ea:    u64,
	file_offsets: bool,
	selection:    Option<(u64, u64)>,
	bitness:      u32,
	chunk_ea:     u64,
	chunk_len:    usize,
	chunk_fo:     Option<u64>,
	patches_hash: u64,
}

/// Mounts the synchronized hex view surface under `parent`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64, state: &mut HexState) {
	let r = ui!(ui, parent =>
		<div class="da-hex">
			<div class="da-hex-head" role="toolbar" aria-label="Hex view controls">
				<button
					ref=mode_btn
					class="btn sm quiet da-hex-mode"
					aria-pressed="false"
					title="Toggle between virtual addresses and file offsets"
				>{"VA"}</button>
				<span ref=readout class="da-hex-readout">{"—"}</span>
				<span class="da-hex-spacer"/>
				<button
					ref=patch_btn
					class="btn sm da-hex-patch"
					title="Patch bytes at the current address"
				>{"Patch Bytes…"}</button>
				<button
					ref=only_btn
					class="btn sm quiet da-pane-act hidden"
					title="Maximize Hex view"
				>{"Only Hex"}</button>
				<button
					ref=swap_btn
					class="btn sm quiet da-pane-act hidden"
					title="Swap split panes"
				>{"Swap ⇄"}</button>
				<button
					ref=close_btn
					class="btn sm quiet da-pane-act hidden"
					title="Close split view"
				>{"Close ×"}</button>
			</div>
			<div class="da-hex-cols" aria-hidden="true">
				<span ref=addr_col_hdr class="da-hex-col-addr">{"Address"}</span>
				<span class="da-hex-col-hex">{"00 01 02 03 04 05 06 07  08 09 0a 0b 0c 0d 0e 0f"}</span>
				<span class="da-hex-col-ascii">{"ASCII"}</span>
			</div>
			<div ref=body class="da-hex-body"/>
		</div>
	);

	state.root = Some(r.root);
	state.body = Some(r.body);

	ui.set_state(r.root, HexDom {
		mode_btn:          r.mode_btn,
		readout:           r.readout,
		addr_col_hdr:      r.addr_col_hdr,
		only_btn:          r.only_btn,
		swap_btn:          r.swap_btn,
		close_btn:         r.close_btn,
		last_sig:          None,
		last_cursor_ea:    0,
		last_requested_ea: None,
		last_chunk_ea:     0,
	});

	// Toggle VA ↔ File Offset display.
	ui.on(r.mode_btn, EventKind::Click, move |app: &mut Tern, _| {
		if let Some(view) = app.stage.disasm_mut(id) {
			view.hex.file_offsets = !view.hex.file_offsets;
			view.hex.rev = view.hex.rev.wrapping_add(1);
		}
		app.render();
	});

	// Open the Patch Bytes modal pre-populated with bytes at cursor/selection.
	ui.on(r.patch_btn, EventKind::Click, move |app: &mut Tern, _| {
		let (ea, hex_input) = app
			.stage
			.disasm(id)
			.map_or((0, String::new()), |v| (v.cursor_ea, prefill_patch_hex(v)));
		super::open_modal(app, id, ActiveModal::PatchBytes { ea, hex_input });
	});

	// Split arrangement controls.
	ui.on(r.only_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::maximize_view(app, id, PrimaryMode::Hex);
	});
	ui.on(r.swap_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::swap_panes(app, id);
	});
	ui.on(r.close_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::close_split(app, id);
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
		patches_hash,
	};

	let Some((
		mode_btn,
		readout,
		addr_col_hdr,
		only_btn,
		swap_btn,
		close_btn,
		prev_sig,
		prev_cursor_ea,
	)) = ui.state::<HexDom>(root).map(|d| {
		(
			d.mode_btn,
			d.readout,
			d.addr_col_hdr,
			d.only_btn,
			d.swap_btn,
			d.close_btn,
			d.last_sig.clone(),
			d.last_cursor_ea,
		)
	})
	else {
		return;
	};

	// Keep split-pane header actions synced with block layout.
	let in_split = block.split_open && block.mode != PrimaryMode::Hex;
	ui.toggle_class(only_btn, "hidden", !in_split);
	ui.toggle_class(swap_btn, "hidden", !in_split);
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
	let mode_label = if view.hex.file_offsets {
		"File Offset"
	} else {
		"VA"
	};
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
	ui.set_text(
		addr_col_hdr,
		if view.hex.file_offsets {
			"File Offset"
		} else {
			"Address"
		},
	);

	let readout_text = format_readout(view);
	ui.set_text(readout, &readout_text);

	// Render 16-byte rows.
	let cur_row = render_hex_rows(ui, body, view);

	// Gently scroll the active cursor row into view when cursor_ea changed.
	if view.cursor_ea != prev_cursor_ea
		&& let Some(row_node) = cur_row
	{
		ui.scroll_into_view_within(row_node, body, ScrollBlock::Nearest);
	}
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

fn render_hex_rows(ui: &mut Ui<Tern>, body: NodeId, view: &DisasmView) -> Option<NodeId> {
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

	let chunk_start = chunk.ea;
	let chunk_end = chunk_start.saturating_add(chunk.bytes.len() as u64);
	let first_row_ea = chunk_start & !0xf;
	let last_row_ea = chunk_end.saturating_sub(1) & !0xf;

	let id = view.id;
	let cursor_ea = view.cursor_ea;
	let sel = view.hex.selection;
	let bitness = view.meta.bitness;
	let file_offsets = view.hex.file_offsets;

	let mut cur_row_node = None;
	let mut row_ea = first_row_ea;

	loop {
		let row_end = row_ea.saturating_add(BYTES_PER_ROW as u64);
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

		if row_has_cur {
			cur_row_node = Some(r.root);
		}

		for col in 0..BYTES_PER_ROW {
			if col == 8 {
				ui!(ui, r.hex_cells => <span class="da-hex-gap"/>);
			}

			let byte_ea = row_ea.saturating_add(col as u64);
			let byte = if byte_ea >= chunk_start && byte_ea < chunk_end {
				chunk.bytes.get((byte_ea - chunk_start) as usize).copied()
			} else {
				None
			};

			let Some(b) = byte else {
				ui!(ui, r.hex_cells => <span class="da-hex-b da-hex-byte is-empty">{"  "}</span>);
				ui!(ui, r.ascii_cells => <span class="da-hex-ch is-empty">{" "}</span>);
				continue;
			};

			let patch = patches.get(&byte_ea).copied();
			let is_print = (0x20..=0x7e).contains(&b);
			let is_cur = byte_ea == cursor_ea;
			let is_sel = sel.is_some_and(|(s, e)| byte_ea >= s && byte_ea <= e);
			let is_patched = patch.is_some();
			let is_zero = b == 0;

			let hex_text = format!("{b:02x}");
			let asc_text = if is_print {
				String::from(b as char)
			} else {
				String::from(".")
			};

			let h_node = ui!(ui, r.hex_cells =>
				<span
					class="da-hex-b da-hex-byte"
					class:is-zero={is_zero}
					class:is-cur={is_cur}
					class:is-sel={is_sel}
					class:is-patched={is_patched}
				>{hex_text}</span>
			)
			.root;
			let a_node = ui!(ui, r.ascii_cells =>
				<span
					class="da-hex-ch"
					class:is-printable={is_print}
					class:is-nonprint={!is_print}
					class:is-cur={is_cur}
					class:is-sel={is_sel}
					class:is-patched={is_patched}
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
				ui.set_attr(h_node, "title", tip.clone());
				ui.set_attr(a_node, "title", tip);
			}

			bind_byte_click(ui, h_node, id, byte_ea);
			bind_byte_click(ui, a_node, id, byte_ea);
		}

		ui!(ui, r.ascii_cells => <span class="da-hex-pipe">{"|"}</span>);

		if row_ea >= last_row_ea {
			break;
		}
		match row_ea.checked_add(BYTES_PER_ROW as u64) {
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
			if extend && anchor != 0 {
				view.hex.selection = Some((anchor.min(byte_ea), anchor.max(byte_ea)));
			} else {
				view.hex.selection = Some((byte_ea, byte_ea));
			}
			view.hex.rev = view.hex.rev.wrapping_add(1);
			let root = view.root;
			app.ui.focus(root);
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
			let in_sel = view
				.hex
				.selection
				.is_some_and(|(s, e)| byte_ea >= s && byte_ea <= e);
			if !in_sel {
				view.hex.selection = Some((byte_ea, byte_ea));
				view.hex.rev = view.hex.rev.wrapping_add(1);
				moved_cursor = true;
			}
			let root = view.root;
			app.ui.focus(root);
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

	if let Some((s, e)) = view.hex.selection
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
