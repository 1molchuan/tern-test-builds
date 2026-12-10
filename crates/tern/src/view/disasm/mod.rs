//! Disassembler blocks: native GPU-accelerated binary analysis workspace in
//! Tern.
//!
//! ```text
//! .tn-pane.disasm
//!   .da-root
//!     .da-head      binary name, dirty dot, slice pill, backend pill, [Disasm|Graph|Pseudo|Hex] [◫] [G] [X] [⌘S] [Raw]
//!     .da-navband   14px interactive color-coded address-space minimap
//!     .da-main
//!       .da-side    collapsible docked navigator (Funcs · Strings · Types · Imports · Exports · Segs · Marks)
//!       .da-stage   primary surface (Linear ⇄ Graph ⇄ Pseudo ⇄ Hex) + optional synced companion split
//!       .da-sheet   resizable right EA Inspector sheet (Xrefs · Stack/Locals · Data Interpreter · Type)
//!     .da-drawer    collapsible bottom drawer (Python REPL · Analysis Log · Patched Bytes)
//!     .da-foot      compact status line (EA, segment, file offset, function, cursor sync)
//!     .da-modal-host floating glass modals (Jump G, Xrefs X, Rename N, Set Type Y, Comment ;, Search, Patch)
//! ```

pub mod drawer;
pub mod graph;
pub mod hex;
pub mod inspector;
pub mod keys;
pub mod linear;
pub mod menus;
pub mod modals;
pub mod navband;
pub mod pseudo;
pub mod sidebar;
pub mod state;

use std::{
	fs,
	path::{Path, PathBuf},
	sync::Arc,
};

use stencil_disasm::{
	BackendId, DisasmEvent, DisasmOp, DisasmReply, InvalidationScope, LayoutMetrics, ListSort,
	OpenOptions, analyze_static, is_supported_binary, layout_cfg, layout_proximity,
	static_linear_slice,
};
use stencil_kit::ToastLevel;
use stencil_tern_icons::Icon;
use stencil_ui::{
	AttrValue, EventKind, InlineStyle, NodeId, PointerButton, Ui,
	css::{Length, Property, Value},
	ui,
};

pub use self::state::{
	ActiveModal, BackendPhase, DisasmManager, DisasmView, DrawerState, GraphState, HexState,
	InspectorState, LINEAR_PAGE_ROWS, LinearState, PendingKind, PseudoState, ReplEntry, ResizeDrag,
	ResizeTarget, SidebarState,
};
use super::Tern;
use crate::session::{
	Pane,
	disasm::{
		Bookmark, DEFAULT_DRAWER_HEIGHT, DEFAULT_INSPECTOR_WIDTH, DEFAULT_SIDE_WIDTH,
		DEFAULT_SPLIT_RATIO, DisasmBlock, DrawerTab, PrimaryMode, SideTab, SplitCompanion,
	},
	file::{FileRef, Open, Where},
	hosts,
};

/// Leading bytes read when sniffing whether a file should route to
/// `DisasmBlock`.
const SNIFF_BYTES: usize = 512;

/// Whether `file` on its host should open in a `DisasmBlock` (respecting user
/// settings and keeping `Where::Glimpse` previews on the fast metadata card).
pub fn opens_file(app: &Tern, file: &FileRef, how: Where, has_line: bool) -> bool {
	if has_line
		|| matches!(how, Where::Glimpse)
		|| !app.session.settings.disasm.open_executables
		|| file.host != hosts::LOCAL
	{
		return false;
	}
	if BackendId::database_owner(&file.path).is_some() {
		return file.path.is_file();
	}
	let Ok(mut f) = fs::File::open(&file.path) else {
		return false;
	};
	use std::io::Read as _;
	let mut buf = [0u8; SNIFF_BYTES];
	let Ok(n) = f.read(&mut buf) else {
		return false;
	};
	is_supported_binary(&file.path, &buf[..n])
}

/// Opens `file` in a new (or reused) `DisasmBlock` pane at `how`.
pub fn open_file(app: &mut Tern, file: FileRef, how: Where) -> Option<u64> {
	let how = match how {
		Where::Preview | Where::Replace(_) => Where::Default,
		other => other,
	};
	let block = DisasmBlock::new(file.path.clone(), None, &app.session.settings.disasm);
	let id = app.session.open_disasm(file.host, block, how);
	app.render();
	Some(id)
}

/// Opens an arbitrary path on local host in a `DisasmBlock` (called from
/// metadata cards, palette, or File menu).
pub fn open_path(app: &mut Tern, path: PathBuf, slice_arch: Option<String>, how: Where) -> u64 {
	let block = DisasmBlock::new(path, slice_arch, &app.session.settings.disasm);
	let id = app.session.open_disasm(hosts::LOCAL, block, how);
	app.render();
	id
}

/// Mounts a [`DisasmView`] inside `.tn-body` for pane `id`.
pub fn mount(ui: &mut Ui<Tern>, body: NodeId, id: u64, block: &DisasmBlock) -> DisasmView {
	let r = ui!(ui, body =>
		<div class="da-root" tabindex=0>
			<div ref=head class="da-head" role="toolbar">
				<div class="da-head-id">
					<span class="da-head-ico"><i:cpu/></span>
					<span class="da-head-name" title={block.path.display().to_string()}>{block.name().to_owned()}</span>
					<span ref=slice_host class="da-slice-host"/>
					<span ref=status_pill class="da-status-pill">{"Loading…"}</span>
				</div>
				<div class="da-head-center">
					<div ref=mode_host class="da-mode-seg"/>
					<button ref=split_btn class="btn sm quiet da-btn-split" title="Toggle split view">{"◫"}</button>
					<button ref=swap_btn class="btn sm quiet da-btn-swap hidden" title="Swap left and right panes">{"⇄"}</button>
				</div>
				<div class="da-head-acts">
					<button ref=jump_btn class="btn sm quiet" title="Jump anywhere (G)">{"Jump"}</button>
					<button ref=xref_btn class="btn sm quiet" title="Cross-references (X)">{"Xrefs"}</button>
					<button ref=insp_btn class="btn sm quiet da-btn-insp" title="Toggle Inspector (])">{"Info"}</button>
					<button ref=repl_btn class="btn sm quiet da-btn-repl" title="Toggle Python REPL & Log (⌘J)">{"REPL"}</button>
					<button ref=save_btn class="btn sm quiet" title="Save database (⌘S)">{"Save"}</button>
					<button ref=raw_btn class="btn sm quiet" title="Open raw Hex / Metadata view">{"Raw"}</button>
				</div>
			</div>
			<div ref=nav_host class="da-nav-slot"/>
			<div ref=main_row class="da-main">
				<div ref=side_host class="da-side-slot"/>
				<div ref=side_resizer class="da-resizer da-resizer-v" role="separator" aria-orientation="vertical" title="Drag to resize sidebar (double-click to reset)"/>
				<div ref=stage class="da-stage">
					<div ref=primary_slot class="da-primary-slot"/>
					<div ref=stage_resizer class="da-resizer da-resizer-v" role="separator" aria-orientation="vertical" title="Drag to resize split (double-click to reset)"/>
					<div ref=split_slot class="da-split-slot"/>
				</div>
				<div ref=insp_resizer class="da-resizer da-resizer-v" role="separator" aria-orientation="vertical" title="Drag to resize inspector (double-click to reset)"/>
				<div ref=insp_host class="da-insp-slot"/>
			</div>
			<div ref=drawer_resizer class="da-resizer da-resizer-h" role="separator" aria-orientation="horizontal" title="Drag to resize drawer (double-click to reset)"/>
			<div ref=drawer_host class="da-drawer-slot"/>
			<div ref=foot class="da-foot"/>
			<div ref=modal_host class="da-modal-host"/>
		</div>
	);

	// Wire header buttons
	ui.on(r.split_btn, EventKind::Click, move |app: &mut Tern, _| toggle_split(app, id));
	ui.on(r.swap_btn, EventKind::Click, move |app: &mut Tern, _| swap_panes(app, id));
	ui.on(r.jump_btn, EventKind::Click, move |app: &mut Tern, _| {
		open_modal(app, id, ActiveModal::Jump { query: String::new(), selected: 0 });
	});
	ui.on(r.xref_btn, EventKind::Click, move |app: &mut Tern, _| {
		let ea = app.stage.disasm(id).map_or(0, |v| v.cursor_ea);
		open_xrefs_modal(app, id, ea, false);
	});
	ui.on(r.insp_btn, EventKind::Click, move |app: &mut Tern, _| toggle_inspector(app, id));
	ui.on(r.repl_btn, EventKind::Click, move |app: &mut Tern, _| toggle_drawer(app, id, None));
	ui.on(r.save_btn, EventKind::Click, move |app: &mut Tern, _| save_db(app, id));
	ui.on(r.raw_btn, EventKind::Click, move |app: &mut Tern, _| open_raw_file(app, id));

	// Wire draggable resize handles
	wire_resizer(ui, r.side_resizer, id, ResizeTarget::Side);
	wire_resizer(ui, r.stage_resizer, id, ResizeTarget::Stage);
	wire_resizer(ui, r.insp_resizer, id, ResizeTarget::Inspector);
	wire_resizer(ui, r.drawer_resizer, id, ResizeTarget::Drawer);

	// Mode segmented buttons in header
	for mode in [PrimaryMode::Linear, PrimaryMode::Graph, PrimaryMode::Pseudo, PrimaryMode::Hex] {
		let btn = ui!(ui, r.mode_host =>
			<button class="da-seg-btn" data-mode={mode.code()}>{mode.label()}</button>
		)
		.root;
		ui.on(btn, EventKind::Click, move |app: &mut Tern, _| set_mode(app, id, mode));
	}

	// Keyboard handler on root
	ui.on(r.root, EventKind::KeyDown, move |app: &mut Tern, ev| {
		if let Some(press) = ev.key_press()
			&& keys::handle_key(app, id, &press)
		{
			ev.stop();
			ev.prevent();
		}
	});

	let (navband_root, navband_canvas, navband_tip) = navband::mount(ui, r.nav_host, id);

	let mut linear_state = LinearState { row_height: 20.0, ..LinearState::default() };
	let mut graph_state = GraphState::default();
	let mut pseudo_state = PseudoState::default();
	let mut hex_state = HexState::default();
	let mut sidebar_state = SidebarState::default();
	let mut inspector_state = InspectorState::default();
	let mut drawer_state = DrawerState::default();

	sidebar::mount(ui, r.side_host, id, &mut sidebar_state);
	linear::mount(ui, r.primary_slot, id, &mut linear_state);
	graph::mount(ui, r.primary_slot, id, &mut graph_state);
	pseudo::mount(ui, r.split_slot, id, &mut pseudo_state);
	hex::mount(ui, r.split_slot, id, &mut hex_state);
	inspector::mount(ui, r.insp_host, id, &mut inspector_state);
	drawer::mount(ui, r.drawer_host, id, &mut drawer_state);

	// Instant Tier-0 static analysis so UI renders in <5ms while worker boots.
	let mut view = DisasmView {
		id,
		root: r.root,
		head: r.head,
		status_pill: r.status_pill,
		mode_host: r.mode_host,
		split_btn: r.split_btn,
		swap_btn: r.swap_btn,
		slice_host: r.slice_host,
		save_btn: r.save_btn,
		navband_root,
		navband_canvas,
		navband_tip,
		main_row: r.main_row,
		side_resizer: r.side_resizer,
		stage: r.stage,
		primary_slot: r.primary_slot,
		stage_resizer: r.stage_resizer,
		split_slot: r.split_slot,
		insp_resizer: r.insp_resizer,
		drawer_resizer: r.drawer_resizer,
		resize_drag: None,
		modal_host: r.modal_host,
		foot: r.foot,
		path: block.path.clone(),
		raw_bytes: None,
		static_snap: None,
		meta: stencil_disasm::BinaryMeta { module: block.name().to_owned(), ..Default::default() },
		phase: BackendPhase::Starting,
		active_backend: block.backend,
		dirty: false,
		nav_band: Default::default(),
		nav_hover_ea: None,
		nav_back: Default::default(),
		nav_forward: Vec::new(),
		cursor_ea: block.cursor_ea,
		current_func_ea: None,
		last_layout: (
			PrimaryMode::Linear,
			false,
			SplitCompanion::Pseudo,
			SideTab::Functions,
			false,
			false,
			false,
			DrawerTab::Repl,
		),
		modal: ActiveModal::None,
		modal_rev: 0,
		modal_rendered: 0,
		linear: linear_state,
		graph: graph_state,
		pseudo: pseudo_state,
		hex: hex_state,
		sidebar: sidebar_state,
		inspector: inspector_state,
		drawer: drawer_state,
	};

	seed_static_snapshot(&mut view, &block.path, block.slice_arch.as_deref());
	view
}

/// Populates instant Tier-0 static metadata/strings/segments/hex from disk.
fn seed_static_snapshot(view: &mut DisasmView, path: &Path, slice_arch: Option<&str>) {
	if let Ok(snap) = analyze_static(path, slice_arch) {
		view.meta = snap.meta.clone();
		view.nav_band = snap.nav_band.clone();
		view.linear.metrics = snap.linear_metrics.clone();
		view.sidebar.functions = snap.functions.clone();
		view.sidebar.functions_total = snap.functions.len() as u64;
		view.sidebar.strings = snap.strings.clone();
		view.sidebar.strings_total = snap.strings.len() as u64;
		view.sidebar.imports = snap.imports.clone();
		view.sidebar.imports_total = snap.imports.len() as u64;
		view.sidebar.exports = snap.exports.clone();
		view.sidebar.exports_total = snap.exports.len() as u64;
		view.sidebar.segments = snap.segments.clone();
		view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
		if view.cursor_ea == 0 {
			view.cursor_ea = snap.meta.entry_ea.max(snap.meta.min_ea);
		}
		if let Ok(bytes) = fs::read(path) {
			let slice_rows = static_linear_slice(&snap, &bytes, 0, LINEAR_PAGE_ROWS as usize);
			view.linear.insert_page(0, slice_rows.rows);
			let hex_len = bytes.len().min(4096);
			view.hex.chunk = stencil_disasm::BytesChunk {
				ea:          view.meta.base_ea,
				bytes:       bytes[..hex_len].to_vec(),
				file_offset: Some(0),
			};
			view.hex.base_ea = view.meta.base_ea;
			view.hex.rev = view.hex.rev.wrapping_add(1);
			view.raw_bytes = Some(Arc::from(bytes));
		}
		view.static_snap = Some(snap);
		view.push_log(format!(
			"Tier-0 static analysis ready: {} ({}, {} {}-bit)",
			view.meta.module, view.meta.format, view.meta.arch, view.meta.bitness
		));
	}
}

/// Ensures every mounted `DisasmBlock` has a live backend session and syncs all
/// subviews.
pub fn sync(app: &mut Tern) {
	let blocks: Vec<(u64, DisasmBlock)> = app
		.session
		.panes
		.iter()
		.filter_map(|p| p.disasm().map(|b| (p.id, b.clone())))
		.collect();

	// Clean up sessions for closed panes.
	#[cfg(native)]
	{
		let live_ids: stencil_hash::HashSet<u64> = blocks.iter().map(|(id, _)| *id).collect();
		let stale: Vec<u64> = app
			.disasm
			.sessions
			.keys()
			.copied()
			.filter(|id| !live_ids.contains(id))
			.collect();
		for id in stale {
			app.disasm.close(id, true);
		}
	}

	let config = app.session.settings.disasm.backend_config();
	for (id, block) in blocks {
		#[cfg(native)]
		if !app.disasm.sessions.contains_key(&id) {
			let wake = app.disasm.wake.clone();
			let opts = OpenOptions {
				path:       block.path.clone(),
				slice_arch: block.slice_arch.clone(),
				backend:    block.backend,
				config:     config.clone(),
			};
			let session = stencil_disasm::supervisor::DisasmSession::start(opts, wake);
			app.disasm.sessions.insert(id, session);
		}
		#[cfg(not(native))]
		let _ = &config;

		if let Some(view) = app.stage.disasm_mut(id) {
			sync_one(&mut app.ui, view, &block);
		}
	}
}

/// Wires pointer-captured drag resizing and double-click default reset onto a
/// `.da-resizer` handle.
fn wire_resizer(ui: &mut Ui<Tern>, node: NodeId, id: u64, target: ResizeTarget) {
	ui.on(node, EventKind::PointerDown, move |app: &mut Tern, ev| {
		if ev.button != PointerButton::Primary {
			return;
		}
		let Some(start_value) = app
			.session
			.pane(id)
			.and_then(Pane::disasm)
			.map(|b| match target {
				ResizeTarget::Side => b.side_width.clamp(180.0, 460.0),
				ResizeTarget::Stage => b.clamped_split_ratio(),
				ResizeTarget::Inspector => b.inspector_width.clamp(220.0, 520.0),
				ResizeTarget::Drawer => b.drawer_height.clamp(120.0, 480.0),
			})
		else {
			return;
		};
		let start_coord = match target {
			ResizeTarget::Drawer => ev.y,
			ResizeTarget::Side | ResizeTarget::Stage | ResizeTarget::Inspector => ev.x,
		};
		if let Some(view) = app.stage.disasm_mut(id) {
			view.resize_drag = Some(ResizeDrag { target, start_coord, start_value });
		}
		app.ui.set_pointer_capture(node);
		app.ui.add_class(node, "is-dragging");
		ev.prevent();
		ev.stop();
	});

	ui.on(node, EventKind::PointerMove, move |app: &mut Tern, ev| {
		let Some((drag, stage_node)) = app.stage.disasm(id).and_then(|v| {
			v.resize_drag
				.filter(|d| d.target == target)
				.map(|d| (d, v.stage))
		}) else {
			return;
		};
		let z = app.ui.zoom_of(node).at_least(0.01);
		let stage_w = app.ui.rect(stage_node).w;
		let updated = if let Some(pane) = app.session.pane_mut(id)
			&& let Some(b) = pane.disasm_mut()
		{
			match target {
				ResizeTarget::Side => {
					b.side_width = (drag.start_value + z.local(ev.x - drag.start_coord))
						.clamp(180.0, 460.0)
						.round();
				},
				ResizeTarget::Stage => {
					if stage_w > 1.0 {
						let sign = if b.split_swapped { -1.0 } else { 1.0 };
						let delta = sign * (ev.x - drag.start_coord) / stage_w;
						b.split_ratio = (drag.start_value + delta).clamp(0.2, 0.8);
					}
				},
				ResizeTarget::Inspector => {
					b.inspector_width = (drag.start_value + z.local(drag.start_coord - ev.x))
						.clamp(220.0, 520.0)
						.round();
				},
				ResizeTarget::Drawer => {
					b.drawer_height = (drag.start_value + z.local(drag.start_coord - ev.y))
						.clamp(120.0, 480.0)
						.round();
				},
			}
			Some(b.clone())
		} else {
			None
		};
		if let Some(block) = updated
			&& let Some(view) = app.stage.disasm(id)
		{
			apply_panel_sizes(&mut app.ui, view, &block);
		}
	});

	for end_kind in [EventKind::PointerUp, EventKind::PointerCancel, EventKind::LostPointerCapture] {
		ui.on(node, end_kind, move |app: &mut Tern, _| {
			let ended = app
				.stage
				.disasm_mut(id)
				.and_then(|v| v.resize_drag.take_if(|d| d.target == target))
				.is_some();
			if ended {
				app.ui.remove_class(node, "is-dragging");
				app.ui.release_pointer_capture();
				app.render();
			}
		});
	}

	ui.on(node, EventKind::DblClick, move |app: &mut Tern, ev| {
		ev.stop();
		if let Some(pane) = app.session.pane_mut(id)
			&& let Some(b) = pane.disasm_mut()
		{
			match target {
				ResizeTarget::Side => b.side_width = DEFAULT_SIDE_WIDTH,
				ResizeTarget::Stage => b.split_ratio = DEFAULT_SPLIT_RATIO,
				ResizeTarget::Inspector => b.inspector_width = DEFAULT_INSPECTOR_WIDTH,
				ResizeTarget::Drawer => b.drawer_height = DEFAULT_DRAWER_HEIGHT,
			}
		}
		app.render();
	});
}

/// Applies flex ratios and explicit widths/heights to the resizable workspace
/// panels (`sidebar`, `primary_slot`/`split_slot`, `inspector`, `drawer`).
fn apply_panel_sizes(ui: &mut Ui<Tern>, view: &DisasmView, block: &DisasmBlock) {
	let (primary_grow, split_grow) = if block.split_open {
		let r = block.clamped_split_ratio();
		(r, 1.0 - r)
	} else {
		(1.0, 1.0)
	};
	ui.set_style(
		view.primary_slot,
		InlineStyle::new()
			.with(Property::FlexGrow, Value::Number(primary_grow))
			.with(Property::FlexShrink, Value::Number(1.0))
			.with(Property::FlexBasis, Length::Px(0.0)),
	);
	ui.set_style(
		view.split_slot,
		InlineStyle::new()
			.with(Property::FlexGrow, Value::Number(split_grow))
			.with(Property::FlexShrink, Value::Number(1.0))
			.with(Property::FlexBasis, Length::Px(0.0)),
	);

	if let Some(side_root) = view.sidebar.root {
		let w = if block.side_collapsed {
			44.0
		} else {
			block.side_width.clamp(180.0, 460.0)
		};
		ui.set_style(side_root, InlineStyle::new().with(Property::Width, Length::Px(w)));
	}
	if let Some(insp_root) = view.inspector.root {
		ui.toggle_class(insp_root, "hidden", !block.inspector_open);
		ui.set_style(
			insp_root,
			InlineStyle::new()
				.with(Property::Width, Length::Px(block.inspector_width.clamp(220.0, 520.0))),
		);
	}
	if let Some(drawer_root) = view.drawer.root {
		ui.toggle_class(drawer_root, "hidden", !block.drawer_open);
		ui.set_style(
			drawer_root,
			InlineStyle::new()
				.with(Property::Height, Length::Px(block.drawer_height.clamp(120.0, 480.0))),
		);
	}
}

/// Synchronizes a single mounted [`DisasmView`] against its persisted
/// [`DisasmBlock`].
fn sync_one(ui: &mut Ui<Tern>, view: &mut DisasmView, block: &DisasmBlock) {
	// Status pill text & tone
	let (status_text, is_busy, is_ready, is_warn) = match &view.phase {
		BackendPhase::Starting => (String::from("Starting…"), true, false, false),
		BackendPhase::Working(p) => {
			let pct = p.percent.map_or_else(String::new, |v| format!(" {v}%"));
			(format!("{}{pct}", p.phase), true, false, false)
		},
		BackendPhase::Ready => {
			let label = if view.meta.backend_label.is_empty() {
				view
					.active_backend
					.map_or("Ready", BackendId::label)
					.to_owned()
			} else {
				view.meta.backend_label.clone()
			};
			(label, false, true, false)
		},
		BackendPhase::Fallback(_) => (String::from("Static"), false, false, true),
	};
	ui.set_text(view.status_pill, &status_text);
	ui.toggle_class(view.status_pill, "is-busy", is_busy);
	ui.toggle_class(view.status_pill, "is-ready", is_ready);
	ui.toggle_class(view.status_pill, "is-warn", is_warn);

	// Dirty indicator on Save button
	ui.toggle_class(view.save_btn, "is-dirty", view.dirty);
	ui.set_text(view.save_btn, if view.dirty { "Save ●" } else { "Save" });

	// Active mode button highlight
	for child in ui.children(view.mode_host).to_vec() {
		let active = ui
			.attr(child, "data-mode")
			.and_then(AttrValue::text)
			.as_deref()
			== Some(block.mode.code());
		ui.toggle_class(child, "on", active);
	}

	// Fat Mach-O slice selector pill
	ui.clear_children(view.slice_host);
	if let Some(fat) = &view.meta.fat {
		for slice in &fat.slices {
			let is_cur = slice.arch == fat.slice.arch;
			let arch = slice.arch.clone();
			let id = view.id;
			let btn = ui!(ui, view.slice_host =>
				<button class="da-slice-pill" class:on={is_cur}>{slice.arch.clone()}</button>
			)
			.root;
			ui.on(btn, EventKind::Click, move |app: &mut Tern, _| {
				switch_slice(app, id, arch.clone());
			});
		}
	}

	// Layout classes & panel visibility (clean 1-pane or 2-pane split)
	let (show_linear, show_graph, show_pseudo, show_hex) = block.visible_surfaces();
	let show_split = block.split_open;
	let show_primary_slot = show_linear || show_graph;
	let show_split_slot = show_pseudo || show_hex;

	ui.toggle_class(view.root, "side-collapsed", block.side_collapsed);
	ui.toggle_class(view.root, "has-split", show_split);
	ui.toggle_class(view.root, "has-inspector", block.inspector_open);
	ui.toggle_class(view.root, "has-drawer", block.drawer_open);
	ui.toggle_class(view.stage, "is-swapped", show_split && block.split_swapped);
	ui.toggle_class(view.split_btn, "on", show_split);
	ui.toggle_class(view.swap_btn, "hidden", !show_split);
	ui.toggle_class(view.swap_btn, "on", show_split && block.split_swapped);

	// Position primary & companion views cleanly in their slots
	if let Some(n) = view.linear.root {
		ui.toggle_class(n, "hidden", !show_linear);
	}
	if let Some(n) = view.graph.root {
		ui.toggle_class(n, "hidden", !show_graph);
	}
	if let Some(n) = view.pseudo.root {
		ui.toggle_class(n, "hidden", !show_pseudo);
	}
	if let Some(n) = view.hex.root {
		ui.toggle_class(n, "hidden", !show_hex);
	}
	ui.toggle_class(view.primary_slot, "hidden", !show_primary_slot);
	ui.toggle_class(view.split_slot, "hidden", !show_split_slot);

	// Resizer visibility
	ui.toggle_class(view.side_resizer, "hidden", block.side_collapsed);
	ui.toggle_class(view.stage_resizer, "hidden", !show_split);
	ui.toggle_class(view.insp_resizer, "hidden", !block.inspector_open);
	ui.toggle_class(view.drawer_resizer, "hidden", !block.drawer_open);

	apply_panel_sizes(ui, view, block);

	// Footer status bar
	let seg_name = view
		.sidebar
		.segments
		.iter()
		.find(|s| view.cursor_ea >= s.start_ea && view.cursor_ea < s.end_ea)
		.map_or("-", |s| s.name.as_str());
	let func_name = view
		.inspector
		.ea_info
		.as_ref()
		.and_then(|i| i.func_name.as_deref())
		.or_else(|| {
			view.current_func_ea.and_then(|fea| {
				view
					.sidebar
					.functions
					.iter()
					.find(|f| f.ea == fea)
					.map(|f| f.name.as_str())
			})
		})
		.unwrap_or("—");
	let foot_text = format!(
		"{}  ·  {}  ·  {}  ·  {} {}-bit  ·  {} funcs · {} strings · {} types",
		view.fmt_ea(view.cursor_ea),
		seg_name,
		func_name,
		view.meta.arch,
		view.meta.bitness,
		view.meta.counts.functions.max(view.sidebar.functions_total),
		view.meta.counts.strings.max(view.sidebar.strings_total),
		view.meta.counts.types.max(view.sidebar.types_total),
	);
	ui.set_text(view.foot, &foot_text);

	// Sync each specialized subview
	navband::sync(ui, view);
	sidebar::sync(ui, view, block);
	linear::sync(ui, view, block);
	graph::sync(ui, view, block);
	pseudo::sync(ui, view, block);
	hex::sync(ui, view, block);
	inspector::sync(ui, view, block);
	drawer::sync(ui, view, block);
	modals::sync(ui, view, block);

	view.last_layout = (
		block.mode,
		block.split_open,
		block.split_companion,
		block.side_tab,
		block.side_collapsed,
		block.inspector_open,
		block.drawer_open,
		block.drawer_tab,
	);
}

/// Polls all running disassembler worker sessions for events (called from
/// Tern's poll table).
pub fn poll(app: &mut Tern) {
	#[cfg(not(native))]
	{
		let _ = app;
	}
	#[cfg(native)]
	{
		let ids: Vec<u64> = app.disasm.sessions.keys().copied().collect();
		let mut changed = false;
		for id in ids {
			let mut events = Vec::new();
			if let Some(session) = app.disasm.sessions.get(&id) {
				while let Some(ev) = session.try_recv() {
					events.push(ev);
				}
			}
			for ev in events {
				changed = true;
				handle_event(app, id, ev);
			}
		}
		if changed {
			app.render();
		}
	}
}

#[cfg(native)]
fn handle_event(app: &mut Tern, id: u64, ev: DisasmEvent) {
	match ev {
		DisasmEvent::Progress(p) => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.push_log(format!("[{}] {}", p.phase, p.detail));
				view.phase = BackendPhase::Working(p);
			}
		},
		DisasmEvent::Opened { meta, dirty } => {
			let initial_ea = if let Some(view) = app.stage.disasm_mut(id) {
				view.active_backend = meta.backend;
				view.meta = meta.clone();
				view.dirty = dirty;
				view.phase = BackendPhase::Ready;
				view.linear.invalidate();
				if view.cursor_ea == 0 || view.cursor_ea < meta.min_ea || view.cursor_ea >= meta.max_ea
				{
					view.cursor_ea = if meta.entry_ea != 0 {
						meta.entry_ea
					} else {
						meta.min_ea
					};
				}
				view.push_log(format!(
					"Backend {} ready: {} funcs, {} strings, {} types, {} imports, {} exports",
					meta.backend_label,
					meta.counts.functions,
					meta.counts.strings,
					meta.counts.types,
					meta.counts.imports,
					meta.counts.exports
				));
				view.cursor_ea
			} else {
				return;
			};
			// Kick off initial workspace hydration in parallel on the worker
			// queue!
			submit_op(app, id, DisasmOp::NavBand { buckets: 512 }, PendingKind::NavBand);
			submit_op(app, id, DisasmOp::LinearMetrics, PendingKind::LinearMetrics);
			submit_op(app, id, DisasmOp::ListSegments, PendingKind::Segments);
			submit_op(
				app,
				id,
				DisasmOp::ListFunctions {
					offset: 0,
					limit:  500,
					filter: None,
					sort:   ListSort::Address,
				},
				PendingKind::Functions { filter_seq: 0 },
			);
			submit_op(
				app,
				id,
				DisasmOp::ListStrings {
					offset: 0,
					limit:  500,
					filter: None,
					sort:   ListSort::Address,
				},
				PendingKind::Strings { filter_seq: 0 },
			);
			submit_op(
				app,
				id,
				DisasmOp::ListTypes { offset: 0, limit: 500, filter: None },
				PendingKind::Types { filter_seq: 0 },
			);
			submit_op(
				app,
				id,
				DisasmOp::ListImports { offset: 0, limit: 500, filter: None },
				PendingKind::Imports { filter_seq: 0 },
			);
			submit_op(
				app,
				id,
				DisasmOp::ListExports { offset: 0, limit: 500, filter: None },
				PendingKind::Exports { filter_seq: 0 },
			);
			submit_op(app, id, DisasmOp::PatchedBytes, PendingKind::PatchedBytes);
			jump_to(app, id, initial_ea);
		},
		DisasmEvent::OpenFailed { message } => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.push_log(format!("Backend fallback: {message}"));
				view.phase = BackendPhase::Fallback(message.clone());
			}
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Error,
				&format!("Disassembler running in static mode: {message}"),
				"",
			);
		},
		DisasmEvent::AutoSaved { path } => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.dirty = false;
				view.push_log(format!("Auto-saved database to {path}"));
			}
		},
		DisasmEvent::WorkerExited { message } => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.push_log(format!("Worker exited: {message}"));
				view.phase = BackendPhase::Fallback(message);
			}
		},
		DisasmEvent::Reply { ticket, result, dirty } => {
			let kind = app
				.disasm
				.pending
				.get_mut(&id)
				.and_then(|m| m.remove(&ticket));
			if let Some(view) = app.stage.disasm_mut(id) {
				view.dirty = dirty;
			}
			let Some(kind) = kind else {
				return;
			};
			match result {
				Ok(reply) => apply_reply(app, id, kind, reply),
				Err(err) => {
					if let Some(view) = app.stage.disasm_mut(id) {
						view.push_log(format!("Error: {err}"));
						if matches!(kind, PendingKind::Decompile { .. }) {
							view.pseudo.loading_ea = None;
						}
						if let PendingKind::LinearPage(p) = kind {
							view.linear.inflight.remove(&p);
						}
						if let PendingKind::ReplExec { code } = kind {
							view.drawer.entries.push(ReplEntry {
								code,
								output: String::new(),
								value: None,
								error: Some(err.to_string()),
							});
							view.drawer.rev = view.drawer.rev.wrapping_add(1);
						}
					}
				},
			}
		},
	}
}

fn apply_reply(app: &mut Tern, id: u64, kind: PendingKind, reply: DisasmReply) {
	match (kind, reply) {
		(PendingKind::NavBand, DisasmReply::NavBand(band)) => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.nav_band = band;
			}
		},
		(PendingKind::LinearMetrics, DisasmReply::LinearMetrics(metrics)) => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.linear.metrics = metrics;
			}
			request_linear_page(app, id, 0);
		},
		(PendingKind::LinearPage(page_idx), DisasmReply::LinearSlice(slice)) => {
			if let Some(view) = app.stage.disasm_mut(id) {
				if slice.total_rows > 0 {
					view.linear.metrics.total_rows = slice.total_rows;
				}
				view.linear.insert_page(page_idx, slice.rows);
			}
		},
		(PendingKind::LinearLocate { ea: _, center }, DisasmReply::LinearLocate(Some(row_idx))) => {
			let page = row_idx / LINEAR_PAGE_ROWS;
			if let Some(view) = app.stage.disasm_mut(id) {
				linear::scroll_to_row(&mut app.ui, view, row_idx, center);
			}
			request_linear_page(app, id, page);
			if page > 0 {
				request_linear_page(app, id, page - 1);
			}
			request_linear_page(app, id, page + 1);
		},
		(PendingKind::Cfg(_), DisasmReply::Cfg(cfg)) => {
			let layout = layout_cfg(&cfg, &LayoutMetrics::default());
			if let Some(view) = app.stage.disasm_mut(id) {
				let target_ea = view.cursor_ea;
				view.graph.cfg = Some(cfg);
				view.graph.layout = layout;
				view.graph.show_proximity = false;
				graph::focus_ea(view, target_ea);
			}
		},
		(PendingKind::CallGraph(_), DisasmReply::CallGraph(prox)) => {
			let layout = layout_proximity(&prox, &LayoutMetrics::default());
			if let Some(view) = app.stage.disasm_mut(id) {
				view.graph.proximity = Some(prox);
				view.graph.prox_layout = layout;
				view.graph.show_proximity = true;
				graph::fit_graph(view);
			}
		},
		(PendingKind::Decompile { .. }, DisasmReply::Decompile(func)) => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.pseudo.loading_ea = None;
				let ea = view.cursor_ea;
				view.pseudo.func = Some(func);
				pseudo::update_synced_lines(&mut view.pseudo, ea);
				view.pseudo.rev = view.pseudo.rev.wrapping_add(1);
			}
		},
		(PendingKind::Functions { filter_seq }, DisasmReply::Functions(list)) => {
			if let Some(view) = app.stage.disasm_mut(id)
				&& (filter_seq == 0 || filter_seq == view.sidebar.filter_seq)
			{
				view.sidebar.functions = list.items;
				view.sidebar.functions_total = list.total;
				view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
			}
		},
		(PendingKind::Strings { filter_seq }, DisasmReply::Strings(list)) => {
			if let Some(view) = app.stage.disasm_mut(id)
				&& (filter_seq == 0 || filter_seq == view.sidebar.filter_seq)
			{
				view.sidebar.strings = list.items;
				view.sidebar.strings_total = list.total;
				view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
			}
		},
		(PendingKind::Imports { filter_seq }, DisasmReply::Imports(list)) => {
			if let Some(view) = app.stage.disasm_mut(id)
				&& (filter_seq == 0 || filter_seq == view.sidebar.filter_seq)
			{
				view.sidebar.imports = list.items;
				view.sidebar.imports_total = list.total;
				view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
			}
		},
		(PendingKind::Exports { filter_seq }, DisasmReply::Exports(list)) => {
			if let Some(view) = app.stage.disasm_mut(id)
				&& (filter_seq == 0 || filter_seq == view.sidebar.filter_seq)
			{
				view.sidebar.exports = list.items;
				view.sidebar.exports_total = list.total;
				view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
			}
		},
		(PendingKind::Segments, DisasmReply::Segments(segs)) => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.sidebar.segments = segs;
				view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
			}
		},
		(PendingKind::Types { filter_seq }, DisasmReply::Types(list)) => {
			if let Some(view) = app.stage.disasm_mut(id)
				&& (filter_seq == 0 || filter_seq == view.sidebar.filter_seq)
			{
				view.sidebar.types = list.items;
				view.sidebar.types_total = list.total;
				view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
			}
		},
		(PendingKind::TypeDetail(_), DisasmReply::TypeDetail(detail)) => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.sidebar.selected_type = Some(detail);
				view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
			}
		},
		(PendingKind::Xrefs { ea, open_modal: open_m }, DisasmReply::Xrefs(xrefs)) => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.inspector.xrefs = Some(xrefs);
				view.inspector.rev = view.inspector.rev.wrapping_add(1);
				if open_m {
					view.modal =
						ActiveModal::Xrefs { ea, show_from: false, filter: String::new(), selected: 0 };
					view.modal_rev = view.modal_rev.wrapping_add(1);
				}
			}
		},
		(PendingKind::HexBytes { .. }, DisasmReply::Bytes(chunk)) => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.hex.base_ea = chunk.ea;
				view.hex.chunk = chunk;
				view.hex.rev = view.hex.rev.wrapping_add(1);
			}
		},
		(PendingKind::EaInfo(_), DisasmReply::EaInfo(info)) => {
			let func_ea = info.func_ea;
			if let Some(view) = app.stage.disasm_mut(id) {
				if let Some(fea) = func_ea {
					view.current_func_ea = Some(fea);
				}
				view.inspector.ea_info = Some(info);
				view.inspector.rev = view.inspector.rev.wrapping_add(1);
			}
		},
		(PendingKind::Search { .. }, DisasmReply::Search(hits)) => {
			if let Some(view) = app.stage.disasm_mut(id)
				&& let ActiveModal::Search { hits: dst, searching, selected, .. } = &mut view.modal
			{
				*dst = hits;
				*searching = false;
				*selected = 0;
				view.modal_rev = view.modal_rev.wrapping_add(1);
			}
		},
		(PendingKind::PatchedBytes, DisasmReply::PatchedBytes(patches)) => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.drawer.patches = patches;
				view.drawer.rev = view.drawer.rev.wrapping_add(1);
			}
		},
		(PendingKind::Mutation, DisasmReply::Mutation(res)) => {
			if !res.summary.is_empty() {
				stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, &res.summary, "");
			}
			invalidate_scopes(app, id, &res.invalidated);
		},
		(PendingKind::ReplExec { code }, DisasmReply::Exec(res)) => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.drawer.entries.push(ReplEntry {
					code,
					output: res.output,
					value: res.value,
					error: res.error,
				});
				view.drawer.rev = view.drawer.rev.wrapping_add(1);
			}
			invalidate_scopes(app, id, &res.invalidated);
		},
		(PendingKind::Save, DisasmReply::Saved { path }) => {
			if let Some(view) = app.stage.disasm_mut(id) {
				view.dirty = false;
				view.push_log(format!("Saved database to {path}"));
			}
			stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, "Database saved", "");
		},
		_ => {},
	}
}

/// Refreshes cached views affected by a mutation or Python REPL execution.
fn invalidate_scopes(app: &mut Tern, id: u64, scopes: &[InvalidationScope]) {
	let all = scopes.is_empty() || scopes.contains(&InvalidationScope::All);
	let cur_ea = app.stage.disasm(id).map_or(0, |v| v.cursor_ea);
	let func_ea = app.stage.disasm(id).and_then(|v| v.current_func_ea);

	if all || scopes.contains(&InvalidationScope::Disasm) {
		if let Some(view) = app.stage.disasm_mut(id) {
			view.linear.invalidate();
		}
		submit_op(app, id, DisasmOp::LinearMetrics, PendingKind::LinearMetrics);
		submit_op(app, id, DisasmOp::LinearLocate { ea: cur_ea }, PendingKind::LinearLocate {
			ea:     cur_ea,
			center: false,
		});
	}
	if (all || scopes.contains(&InvalidationScope::Cfg))
		&& let Some(fea) = func_ea
	{
		request_cfg(app, id, fea);
	}
	if (all || scopes.contains(&InvalidationScope::Pseudo))
		&& let Some(fea) = func_ea
	{
		let il = app
			.session
			.pane(id)
			.and_then(Pane::disasm)
			.and_then(|b| b.il_level.clone());
		request_decompile(app, id, fea, il);
	}
	if all || scopes.contains(&InvalidationScope::Functions) {
		let filter = app
			.stage
			.disasm(id)
			.map(|v| v.sidebar.filter.clone())
			.filter(|s| !s.is_empty());
		let sort = app
			.stage
			.disasm(id)
			.map_or(ListSort::Address, |v| v.sidebar.sort);
		submit_op(
			app,
			id,
			DisasmOp::ListFunctions { offset: 0, limit: 500, filter, sort },
			PendingKind::Functions { filter_seq: 0 },
		);
	}
	if all || scopes.contains(&InvalidationScope::Types) {
		submit_op(
			app,
			id,
			DisasmOp::ListTypes { offset: 0, limit: 500, filter: None },
			PendingKind::Types { filter_seq: 0 },
		);
	}
	if all || scopes.contains(&InvalidationScope::NavBand) {
		submit_op(app, id, DisasmOp::NavBand { buckets: 512 }, PendingKind::NavBand);
	}
	if all || scopes.contains(&InvalidationScope::Bytes) {
		submit_op(app, id, DisasmOp::PatchedBytes, PendingKind::PatchedBytes);
		submit_op(
			app,
			id,
			DisasmOp::ReadBytes { ea: cur_ea & !0xf, size: 1024 },
			PendingKind::HexBytes { ea: cur_ea & !0xf },
		);
	}
	submit_op(app, id, DisasmOp::EaInfo { ea: cur_ea }, PendingKind::EaInfo(cur_ea));
	submit_op(app, id, DisasmOp::Xrefs { ea: cur_ea }, PendingKind::Xrefs {
		ea:         cur_ea,
		open_modal: false,
	});
}

// ---------------------------------------------------------------------------
// Public Action API (called by all submodules, keys, menus, and palette)
// ---------------------------------------------------------------------------

/// Submits an operation to block `id`'s worker session.
pub fn submit_op(app: &mut Tern, id: u64, op: DisasmOp, kind: PendingKind) {
	app.disasm.submit(id, op, kind);
}

/// Jumps to `ea` (recording navigation history) and synchronizes every view.
pub fn jump_to(app: &mut Tern, id: u64, ea: u64) {
	if let Some(view) = app.stage.disasm_mut(id) {
		view.record_jump(ea);
	}
	sync_to_ea(app, id, ea, true);
}

/// Synchronizes all views to `ea` without pushing onto navigation history.
pub fn sync_ea(app: &mut Tern, id: u64, ea: u64) {
	if let Some(view) = app.stage.disasm_mut(id) {
		view.cursor_ea = ea;
	}
	sync_to_ea(app, id, ea, false);
}

fn sync_to_ea(app: &mut Tern, id: u64, ea: u64, center_linear: bool) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.cursor_ea = ea;
	}

	let (_show_linear, show_graph, show_pseudo, show_hex, il_level) = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.map_or((true, false, false, false, None), |b| {
			let (l, g, p, h) = b.visible_surfaces();
			(l, g, p, h, b.il_level.clone())
		});

	let (is_ready, func_ea, need_cfg, need_pseudo) = if let Some(view) = app.stage.disasm_mut(id) {
		let fea = view.find_func_containing(ea).or(view.current_func_ea);
		view.current_func_ea = fea;
		pseudo::update_synced_lines(&mut view.pseudo, ea);
		view.pseudo.rev = view.pseudo.rev.wrapping_add(1);
		let need_cfg =
			show_graph && fea.is_some_and(|f| view.graph.cfg.as_ref().is_none_or(|c| c.func_ea != f));
		let need_pseudo = show_pseudo
			&& fea.is_some_and(|f| {
				view.pseudo.func.as_ref().is_none_or(|p| p.func_ea != f)
					&& view.pseudo.loading_ea != Some(f)
			});
		if show_graph && !need_cfg {
			graph::focus_ea(view, ea);
		}
		(view.phase == BackendPhase::Ready, fea, need_cfg, need_pseudo)
	} else {
		return;
	};

	if is_ready {
		submit_op(app, id, DisasmOp::LinearLocate { ea }, PendingKind::LinearLocate {
			ea,
			center: center_linear,
		});
		submit_op(app, id, DisasmOp::EaInfo { ea }, PendingKind::EaInfo(ea));
		submit_op(app, id, DisasmOp::Xrefs { ea }, PendingKind::Xrefs { ea, open_modal: false });
		if need_cfg && let Some(fea) = func_ea {
			request_cfg(app, id, fea);
		}
		if need_pseudo && let Some(fea) = func_ea {
			request_decompile(app, id, fea, il_level);
		}
		if show_hex {
			let aligned = ea & !0xff;
			submit_op(
				app,
				id,
				DisasmOp::ReadBytes { ea: aligned, size: 2048 },
				PendingKind::HexBytes { ea: aligned },
			);
		}
	}
	app.render();
}

/// Navigates backward in the EA history stack (`Esc` / `⌘[`).
pub fn nav_back(app: &mut Tern, id: u64) -> bool {
	let Some(prev) = app.stage.disasm_mut(id).and_then(DisasmView::go_back) else {
		return false;
	};
	sync_to_ea(app, id, prev, true);
	true
}

/// Navigates forward in the EA history stack (`⌘]`).
pub fn nav_forward(app: &mut Tern, id: u64) -> bool {
	let Some(next) = app.stage.disasm_mut(id).and_then(DisasmView::go_forward) else {
		return false;
	};
	sync_to_ea(app, id, next, true);
	true
}

/// Requests a linear disassembly page if not already cached or in flight.
pub fn request_linear_page(app: &mut Tern, id: u64, page_idx: u64) {
	let (should_fetch, is_ready) = if let Some(view) = app.stage.disasm_mut(id) {
		if view.linear.pages.contains_key(&page_idx) || view.linear.inflight.contains(&page_idx) {
			return;
		}
		let start_row = page_idx * LINEAR_PAGE_ROWS;
		if view.linear.metrics.total_rows > 0 && start_row >= view.linear.metrics.total_rows {
			return;
		}
		if view.phase != BackendPhase::Ready {
			// Synthesize immediately from Tier-0 static snapshot if available!
			if let (Some(snap), Some(bytes)) = (&view.static_snap, &view.raw_bytes) {
				let slice = static_linear_slice(snap, bytes, start_row, LINEAR_PAGE_ROWS as usize);
				view.linear.insert_page(page_idx, slice.rows);
			}
			return;
		}
		view.linear.inflight.insert(page_idx);
		(true, true)
	} else {
		(false, false)
	};
	if should_fetch && is_ready {
		submit_op(
			app,
			id,
			DisasmOp::LinearSlice {
				start_row: page_idx * LINEAR_PAGE_ROWS,
				count:     LINEAR_PAGE_ROWS as u32,
			},
			PendingKind::LinearPage(page_idx),
		);
	}
}

/// Requests CFG for function `func_ea`.
pub fn request_cfg(app: &mut Tern, id: u64, func_ea: u64) {
	submit_op(app, id, DisasmOp::Cfg { func_ea }, PendingKind::Cfg(func_ea));
}

/// Requests a Call Graph / Xrefs Proximity Graph around `ea`.
pub fn request_call_graph(app: &mut Tern, id: u64, ea: u64, depth: u32, dir: &str) {
	submit_op(
		app,
		id,
		DisasmOp::CallGraph { ea, depth, dir: dir.to_owned() },
		PendingKind::CallGraph(ea),
	);
}

/// Requests decompilation of function `func_ea`.
pub fn request_decompile(app: &mut Tern, id: u64, func_ea: u64, il_level: Option<String>) {
	if let Some(view) = app.stage.disasm_mut(id) {
		view.pseudo.loading_ea = Some(func_ea);
		view.pseudo.rev = view.pseudo.rev.wrapping_add(1);
	}
	submit_op(
		app,
		id,
		DisasmOp::Decompile { func_ea, il_level: il_level.clone() },
		PendingKind::Decompile { func_ea, il_level },
	);
}

/// Requests detailed layout for local type `name`.
pub fn request_type_detail(app: &mut Tern, id: u64, name: String) {
	submit_op(app, id, DisasmOp::TypeDetail { name: name.clone() }, PendingKind::TypeDetail(name));
}

/// Switches primary stage mode (e.g. `Space` toggles Linear ↔ Graph).
pub fn set_mode(app: &mut Tern, id: u64, mode: PrimaryMode) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.mode = mode;
		if b.split_open {
			match mode {
				PrimaryMode::Pseudo => b.split_companion = SplitCompanion::Pseudo,
				PrimaryMode::Hex => b.split_companion = SplitCompanion::Hex,
				PrimaryMode::Linear | PrimaryMode::Graph => {},
			}
		}
	}
	let ea = app.stage.disasm(id).map_or(0, |v| v.cursor_ea);
	sync_to_ea(app, id, ea, true);
}

/// Toggles Linear Disassembly ↔ CFG Graph Mode (`Space`).
pub fn toggle_graph_mode(app: &mut Tern, id: u64) {
	let cur = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.map_or(PrimaryMode::Linear, |b| b.mode);
	let next = if cur == PrimaryMode::Graph {
		PrimaryMode::Linear
	} else {
		PrimaryMode::Graph
	};
	set_mode(app, id, next);
}

/// Toggles the synchronized companion split (`◫`).
pub fn toggle_split(app: &mut Tern, id: u64) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.split_open = !b.split_open;
		if b.split_open {
			match b.mode {
				PrimaryMode::Pseudo => b.split_companion = SplitCompanion::Pseudo,
				PrimaryMode::Hex => b.split_companion = SplitCompanion::Hex,
				PrimaryMode::Linear | PrimaryMode::Graph => {},
			}
		}
	}
	let ea = app.stage.disasm(id).map_or(0, |v| v.cursor_ea);
	sync_to_ea(app, id, ea, false);
}

/// Swaps the left/right order of the primary and split companion panes.
pub fn swap_panes(app: &mut Tern, id: u64) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.split_swapped = !b.split_swapped;
	}
	app.render();
}

/// Closes the companion split, leaving the single primary surface at 100%
/// width.
pub fn close_split(app: &mut Tern, id: u64) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.split_open = false;
		if matches!(b.mode, PrimaryMode::Pseudo | PrimaryMode::Hex) {
			b.mode = PrimaryMode::Linear;
		}
	}
	app.render();
}

/// Switches to `mode` and closes the split so that single view fills 100% of
/// `.da-stage`.
pub fn maximize_view(app: &mut Tern, id: u64, mode: PrimaryMode) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.mode = mode;
		b.split_open = false;
	}
	let ea = app.stage.disasm(id).map_or(0, |v| v.cursor_ea);
	sync_to_ea(app, id, ea, true);
}

/// Target surface accepted by [`set_secondary_mode`] (accepts either a
/// [`SplitCompanion`] or a [`PrimaryMode`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecondaryTarget {
	/// Companion view (`Pseudo`, `Hex`, `CallGraph`).
	Companion(SplitCompanion),
	/// Primary view mode to show alongside the active view in split mode.
	Mode(PrimaryMode),
}

impl From<SplitCompanion> for SecondaryTarget {
	fn from(value: SplitCompanion) -> Self {
		Self::Companion(value)
	}
}

impl From<PrimaryMode> for SecondaryTarget {
	fn from(value: PrimaryMode) -> Self {
		Self::Mode(value)
	}
}

/// Opens the companion split with `target` (`SplitCompanion` or `PrimaryMode`).
pub fn set_secondary_mode(app: &mut Tern, id: u64, target: impl Into<SecondaryTarget>) {
	let target = target.into();
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.split_open = true;
		match target {
			SecondaryTarget::Companion(SplitCompanion::CallGraph) => {
				b.mode = PrimaryMode::Graph;
				if matches!(b.split_companion, SplitCompanion::CallGraph) {
					b.split_companion = SplitCompanion::Pseudo;
				}
			},
			SecondaryTarget::Companion(companion) => {
				b.split_companion = companion;
				if matches!(b.mode, PrimaryMode::Pseudo | PrimaryMode::Hex) {
					b.mode = PrimaryMode::Linear;
				}
			},
			SecondaryTarget::Mode(PrimaryMode::Pseudo) => {
				b.split_companion = SplitCompanion::Pseudo;
				if matches!(b.mode, PrimaryMode::Pseudo | PrimaryMode::Hex) {
					b.mode = PrimaryMode::Linear;
				}
			},
			SecondaryTarget::Mode(PrimaryMode::Hex) => {
				b.split_companion = SplitCompanion::Hex;
				if matches!(b.mode, PrimaryMode::Pseudo | PrimaryMode::Hex) {
					b.mode = PrimaryMode::Linear;
				}
			},
			SecondaryTarget::Mode(mode @ (PrimaryMode::Linear | PrimaryMode::Graph)) => {
				match b.mode {
					PrimaryMode::Pseudo => b.split_companion = SplitCompanion::Pseudo,
					PrimaryMode::Hex => b.split_companion = SplitCompanion::Hex,
					PrimaryMode::Linear | PrimaryMode::Graph => {},
				}
				b.mode = mode;
			},
		}
	}
	let ea = app.stage.disasm(id).map_or(0, |v| v.cursor_ea);
	sync_to_ea(app, id, ea, false);
}

/// Sets the companion split view kind (alias for [`set_secondary_mode`]).
pub fn set_split_companion(app: &mut Tern, id: u64, companion: SplitCompanion) {
	set_secondary_mode(app, id, companion);
}

/// Toggles display of raw opcode bytes in Linear Disassembly.
pub fn toggle_show_bytes(app: &mut Tern, id: u64) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.show_bytes = !b.show_bytes;
	}
	app.render();
}

/// Toggles demangled symbol names across sidebar, inspector, and views.
pub fn toggle_demangle(app: &mut Tern, id: u64) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.demangle = !b.demangle;
	}
	if let Some(view) = app.stage.disasm_mut(id) {
		view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
		view.inspector.rev = view.inspector.rev.wrapping_add(1);
	}
	app.render();
}

/// Toggles an IDA-style locked token highlight for `ident`.
pub fn toggle_lock_highlight(app: &mut Tern, id: u64, ident: String) {
	if let Some(view) = app.stage.disasm_mut(id) {
		if let Some(idx) = view
			.linear
			.locked_highlights
			.iter()
			.position(|h| h == &ident)
		{
			view.linear.locked_highlights.remove(idx);
		} else {
			view.linear.locked_highlights.push(ident);
		}
		view.pseudo.rev = view.pseudo.rev.wrapping_add(1);
	}
	app.render();
}

/// Clears active and locked token highlights across Linear, Graph, and
/// Pseudocode.
pub fn clear_all_highlights(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.disasm_mut(id) {
		view.linear.highlight = None;
		view.linear.locked_highlights.clear();
		view.pseudo.highlight = None;
		view.pseudo.rev = view.pseudo.rev.wrapping_add(1);
	}
	app.render();
}

/// Switches left sidebar navigator tab.
pub fn set_side_tab(app: &mut Tern, id: u64, tab: SideTab) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.side_tab = tab;
		b.side_collapsed = false;
	}
	if let Some(view) = app.stage.disasm_mut(id) {
		view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
	}
	app.render();
}

/// Toggles left navigator sidebar collapse (`[`).
pub fn toggle_sidebar(app: &mut Tern, id: u64) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.side_collapsed = !b.side_collapsed;
	}
	app.render();
}

/// Toggles right EA inspector sheet (`]`).
pub fn toggle_inspector(app: &mut Tern, id: u64) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.inspector_open = !b.inspector_open;
	}
	app.render();
}

/// Toggles bottom REPL / Output / Patches drawer (`⌘J`).
pub fn toggle_drawer(app: &mut Tern, id: u64, tab: Option<DrawerTab>) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		if let Some(t) = tab {
			if b.drawer_open && b.drawer_tab == t {
				b.drawer_open = false;
			} else {
				b.drawer_open = true;
				b.drawer_tab = t;
			}
		} else {
			b.drawer_open = !b.drawer_open;
		}
	}
	if let Some(view) = app.stage.disasm_mut(id) {
		view.drawer.rev = view.drawer.rev.wrapping_add(1);
	}
	app.render();
}

/// Updates the active token highlight identifier across Linear, Graph, and
/// Pseudocode.
pub fn set_highlight(app: &mut Tern, id: u64, ident: Option<String>) {
	if let Some(view) = app.stage.disasm_mut(id) {
		view.linear.highlight = ident.clone();
		view.pseudo.highlight = ident;
		view.pseudo.rev = view.pseudo.rev.wrapping_add(1);
	}
	app.render();
}

/// Opens a floating glass modal in block `id`.
pub fn open_modal(app: &mut Tern, id: u64, modal: ActiveModal) {
	if let Some(view) = app.stage.disasm_mut(id) {
		view.modal = modal;
		view.modal_rev = view.modal_rev.wrapping_add(1);
	}
	app.render();
}

/// Opens the Xrefs modal (`X` / `Ctrl+X`), refreshing xrefs for `ea` first.
pub fn open_xrefs_modal(app: &mut Tern, id: u64, ea: u64, show_from: bool) {
	if let Some(view) = app.stage.disasm_mut(id) {
		view.modal = ActiveModal::Xrefs { ea, show_from, filter: String::new(), selected: 0 };
		view.modal_rev = view.modal_rev.wrapping_add(1);
	}
	submit_op(app, id, DisasmOp::Xrefs { ea }, PendingKind::Xrefs { ea, open_modal: false });
	app.render();
}

/// Closes any open floating modal in block `id` and restores keyboard focus.
pub fn close_modal(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.disasm_mut(id) {
		view.modal = ActiveModal::None;
		view.modal_rev = view.modal_rev.wrapping_add(1);
		app.ui.focus(view.root);
	}
	app.render();
}

/// Toggles a bookmark at `ea`.
pub fn toggle_bookmark(app: &mut Tern, id: u64, ea: u64) {
	let label = app
		.stage
		.disasm(id)
		.and_then(|v| v.inspector.ea_info.as_ref().and_then(|i| i.name.clone()))
		.unwrap_or_else(|| format!("0x{ea:x}"));
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		if let Some(idx) = b.bookmarks.iter().position(|m| m.ea == ea) {
			b.bookmarks.remove(idx);
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Info,
				&format!("Removed bookmark at 0x{ea:x}"),
				"",
			);
		} else {
			b.bookmarks.push(Bookmark { ea, note: label });
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Info,
				&format!("Bookmarked 0x{ea:x}"),
				"",
			);
		}
	}
	if let Some(view) = app.stage.disasm_mut(id) {
		view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
	}
	app.render();
}

/// Saves the open backend database (`⌘S`).
pub fn save_db(app: &mut Tern, id: u64) {
	submit_op(app, id, DisasmOp::Save, PendingKind::Save);
}

/// Undoes the last database mutation (`⌘Z`).
pub fn undo(app: &mut Tern, id: u64) {
	submit_op(app, id, DisasmOp::Undo, PendingKind::Mutation);
}

/// Redoes the last undone database mutation (`⇧⌘Z`).
pub fn redo(app: &mut Tern, id: u64) {
	submit_op(app, id, DisasmOp::Redo, PendingKind::Mutation);
}

/// Switches a universal Mach-O block to another architecture slice.
pub fn switch_slice(app: &mut Tern, id: u64, arch: String) {
	let path = if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.slice_arch = Some(arch.clone());
		b.path.clone()
	} else {
		return;
	};
	app.disasm.close(id, true);
	if let Some(view) = app.stage.disasm_mut(id) {
		view.phase = BackendPhase::Starting;
		view.linear.invalidate();
		seed_static_snapshot(view, &path, Some(&arch));
	}
	app.render();
}

/// Opens the underlying file in Tern's plain File block (Hex / Metadata Card).
pub fn open_raw_file(app: &mut Tern, id: u64) {
	let Some(path) = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.map(|b| b.path.clone())
	else {
		return;
	};
	let host = hosts::host_of(id);
	super::file::open_source(app, Open {
		file: FileRef { host, path },
		how:  Where::Beside,
		line: None,
		col:  None,
	});
}

/// Whether the focused pane is a `DisasmBlock`.
pub fn focused(app: &Tern) -> Option<u64> {
	let id = app.session.focus_id()?;
	app.session.pane(id)?.disasm().map(|_| id)
}

/// Focuses the block's sidebar filter (called by `⌘F` fallback when not handled
/// locally).
pub fn focus_filter(app: &mut Tern) -> bool {
	let Some(id) = focused(app) else {
		return false;
	};
	let Some(view) = app.stage.disasm(id) else {
		return false;
	};
	sidebar::focus_filter(&mut app.ui, view)
}

/// Returns a structured summary of the DisasmBlock (for `view/read.rs`).
pub fn read(app: &Tern, id: u64) -> serde_json::Value {
	use serde_json::json;
	let Some(view) = app.stage.disasm(id) else {
		let path = app
			.session
			.pane(id)
			.and_then(Pane::disasm)
			.map(|b| b.path.display().to_string());
		return json!({ "path": path, "phase": "unmounted" });
	};
	let cursor = view.fmt_ea(view.cursor_ea);
	json!({
		"module": view.meta.module,
		"path": view.path.display().to_string(),
		"format": view.meta.format,
		"arch": view.meta.arch,
		"bitness": view.meta.bitness,
		"backend": view.meta.backend_label,
		"cursor_ea": cursor,
		"functions": view.meta.counts.functions.max(view.sidebar.functions_total),
		"strings": view.meta.counts.strings.max(view.sidebar.strings_total),
		"types": view.meta.counts.types.max(view.sidebar.types_total),
		"dirty": view.dirty,
	})
}
