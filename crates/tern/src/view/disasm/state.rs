//! Shared runtime state and DOM handles for Tern's Disassembler block
//! (`view/disasm`).
//!
//! Every view submodule (`navband`, `sidebar`, `linear`, `graph`, `pseudo`,
//! `hex`, `inspector`, `drawer`, `modals`, `keys`, `menus`) operates on
//! [`DisasmView`] and [`DisasmManager`] defined here, enabling clean parallel
//! development and modular synchronization across all synchronized views.

use std::{collections::VecDeque, path::PathBuf, sync::Arc};

use stencil_canvas::camera::Camera;
use stencil_disasm::{
	BackendId, BinaryMeta, BytesChunk, CfgGraph, CfgLayout, DecompiledFunc, DisasmLine, DisasmOp,
	EaInfo, ExportInfo, FunctionInfo, ImportInfo, LinearMetrics, ListSort, NavBand, PatchedByte,
	ProgressEvent, ProximityGraph, SearchHit, SearchKind, SegmentInfo, StaticSnapshot, StringInfo,
	TypeDetail, TypeSummary, XrefsResult,
};
use stencil_hash::{HashMap, HashSet};
use stencil_thread::Wake;
use stencil_ui::{NodeId, Ui};

use crate::session::disasm::{DrawerTab, PrimaryMode, SideTab, SplitCompanion};

/// Maximum navigation history depth (`Esc` / `⌘[` / `⌘]`).
pub const MAX_NAV_HISTORY: usize = 256;
/// Number of rows per linear disassembly page fetched from the worker.
pub const LINEAR_PAGE_ROWS: u64 = 256;
/// Maximum cached linear disassembly pages per block.
pub const LINEAR_CACHE_PAGES: usize = 48;

/// Overall loading/analysis phase for one block's backend worker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BackendPhase {
	/// Showing instant Tier-0 static snapshot while worker boots.
	#[default]
	Starting,
	/// Provisioning or analyzing with live progress updates.
	Working(ProgressEvent),
	/// Backend worker is open and ready for full interactive queries.
	Ready,
	/// Backend unavailable or failed to open; staying on Tier-0 static mode.
	Fallback(String),
}

/// What a pending RPC ticket is waiting for.
#[derive(Clone, Debug)]
pub enum PendingKind {
	/// Navigation band refresh.
	NavBand,
	/// Linear virtual-row metrics refresh.
	LinearMetrics,
	/// Linear page fetch for `page_idx` (`start_row = page_idx *
	/// LINEAR_PAGE_ROWS`).
	LinearPage(u64),
	/// Locate virtual row for `ea`, optionally scrolling to center it.
	LinearLocate { ea: u64, center: bool },
	/// CFG fetch for function at `func_ea`.
	Cfg(u64),
	/// Call/Xref proximity graph around `ea`.
	CallGraph(u64),
	/// Decompile function at `func_ea`.
	Decompile { func_ea: u64, il_level: Option<String> },
	/// Paginated Functions list.
	Functions { filter_seq: u64 },
	/// Paginated Strings list.
	Strings { filter_seq: u64 },
	/// Paginated Imports list.
	Imports { filter_seq: u64 },
	/// Paginated Exports list.
	Exports { filter_seq: u64 },
	/// Segments list.
	Segments,
	/// Paginated Local Types list.
	Types { filter_seq: u64 },
	/// Detailed layout for local type `name`.
	TypeDetail(String),
	/// Cross-references for `ea` (if `open_modal`, opens the `X` picker).
	Xrefs { ea: u64, open_modal: bool },
	/// Raw virtual memory bytes for synchronized Hex View.
	HexBytes { ea: u64 },
	/// Inspector EA info.
	EaInfo(u64),
	/// Search hits.
	Search { seq: u64 },
	/// Patched bytes list.
	PatchedBytes,
	/// Database mutation (rename, retype, comment, patch, make_*, undo/redo).
	Mutation,
	/// Python REPL execution.
	ReplExec { code: String },
	/// Explicit save (`⌘S`).
	Save,
}

/// Active floating glass modal / anchored popover inside a Disasm block.
#[derive(Clone, Debug, Default)]
pub enum ActiveModal {
	/// None shown.
	#[default]
	None,
	/// `G` — Jump Anywhere (hex EA, `off:...`, function, string, segment).
	Jump { query: String, selected: usize },
	/// `X` — Cross-References picker (To / From with disassembly preview).
	Xrefs { ea: u64, show_from: bool, filter: String, selected: usize },
	/// `N` — Rename symbol or local variable.
	Rename { target: String, lvar_func: Option<u64>, old_name: String, value: String },
	/// `Y` — Set C type / function prototype (or add/edit local type when
	/// `is_local_type`).
	SetType { target: String, is_local_type: bool, value: String },
	/// `;` / `:` — Edit regular, repeatable, anterior, or pseudocode comment.
	Comment { ea: u64, repeatable: bool, kind: Option<String>, value: String },
	/// `⌘F` / `Alt+B` / `Alt+I` — Search binary (text, bytes, immediate).
	Search {
		kind:      SearchKind,
		query:     String,
		hits:      Vec<SearchHit>,
		selected:  usize,
		searching: bool,
	},
	/// Patch bytes dialog at `ea`.
	PatchBytes { ea: u64, hex_input: String },
}

/// Window-wide manager of live disassembler backend sessions (one per block
/// id).
#[derive(Default)]
pub struct DisasmManager {
	/// Window waker handed to supervisor threads.
	pub wake:     Wake,
	/// Active backend sessions by pane id.
	#[cfg(native)]
	pub sessions: HashMap<u64, stencil_disasm::supervisor::DisasmSession>,
	/// Pending RPC tickets per pane id: `ticket -> PendingKind`.
	pub pending:  HashMap<u64, HashMap<u64, PendingKind>>,
	/// Cached backend probes for Settings › Disassembler.
	pub probes:   Vec<stencil_disasm::BackendProbe>,
}

impl DisasmManager {
	/// Stores the window wake handle for worker notifications.
	pub fn set_wake(&mut self, wake: Wake) {
		self.wake = wake;
	}

	/// Submits an operation to block `id`'s active worker session, recording its
	/// pending kind.
	pub fn submit(&mut self, id: u64, op: DisasmOp, kind: PendingKind) -> Option<u64> {
		#[cfg(native)]
		{
			let session = self.sessions.get(&id)?;
			let ticket = session.submit(op);
			self.pending.entry(id).or_default().insert(ticket, kind);
			Some(ticket)
		}
		#[cfg(not(native))]
		{
			let _ = (id, op, kind);
			None
		}
	}

	/// Cancels the currently running request on block `id`'s worker.
	pub fn cancel(&self, id: u64) {
		#[cfg(native)]
		if let Some(session) = self.sessions.get(&id) {
			session.cancel_current();
		}
		#[cfg(not(native))]
		let _ = id;
	}

	/// Closes and removes block `id`'s worker session.
	pub fn close(&mut self, id: u64, save: bool) {
		self.pending.remove(&id);
		#[cfg(native)]
		if let Some(session) = self.sessions.remove(&id) {
			session.shutdown(save);
		}
		#[cfg(not(native))]
		let _ = save;
	}
}

/// Cached state for the infinite-scroll Linear Disassembly surface.
#[derive(Default)]
pub struct LinearState {
	/// Virtual row count & segment spans.
	pub metrics:           LinearMetrics,
	/// Top visible virtual row (fractional for smooth scrolling).
	pub top_row:           f64,
	/// Currently selected virtual row index.
	pub selected_row:      u64,
	/// LRU-bounded page cache: `page_idx -> Vec<DisasmLine>`.
	pub pages:             HashMap<u64, Vec<DisasmLine>>,
	/// Access order for LRU eviction.
	pub page_order:        VecDeque<u64>,
	/// Pages currently requested in flight.
	pub inflight:          HashSet<u64>,
	/// Highlighted token identifier (e.g. `"reg:rax"`, `"sym:start"`) matched
	/// across viewport.
	pub highlight:         Option<String>,
	/// Locked highlight slots (IDA-style highlight lock).
	pub locked_highlights: Vec<String>,
	/// Row height in CSS px.
	pub row_height:        f32,
	/// Viewport height in CSS px (updated from measured layout).
	pub viewport_h:        f32,
	/// Viewport width in CSS px.
	pub viewport_w:        f32,
	/// Mounted container node for linear disassembly.
	pub root:              Option<NodeId>,
	/// Paint surface node inside linear disassembly.
	pub canvas:            Option<NodeId>,
	/// Overview rail node.
	pub rail:              Option<NodeId>,
}

impl LinearState {
	/// Inserts a fetched page into the LRU cache.
	pub fn insert_page(&mut self, page_idx: u64, rows: Vec<DisasmLine>) {
		self.inflight.remove(&page_idx);
		self.pages.insert(page_idx, rows);
		self.page_order.retain(|&p| p != page_idx);
		self.page_order.push_back(page_idx);
		while self.page_order.len() > LINEAR_CACHE_PAGES {
			if let Some(evict) = self.page_order.pop_front() {
				self.pages.remove(&evict);
			}
		}
	}

	/// Clears all cached pages (called on database mutations).
	pub fn invalidate(&mut self) {
		self.pages.clear();
		self.page_order.clear();
		self.inflight.clear();
	}

	/// Looks up a cached row by global virtual index.
	pub fn row(&self, row_idx: u64) -> Option<&DisasmLine> {
		let page = row_idx / LINEAR_PAGE_ROWS;
		let off = (row_idx % LINEAR_PAGE_ROWS) as usize;
		self.pages.get(&page).and_then(|rows| rows.get(off))
	}
}

/// State for the interactive pan/zoom CFG & Call/Proximity Graph surface.
pub struct GraphState {
	/// Active control-flow graph.
	pub cfg:            Option<CfgGraph>,
	/// Laid-out Sugiyama geometry for `cfg`.
	pub layout:         CfgLayout,
	/// Optional proximity / call graph when viewing Call Graph mode.
	pub proximity:      Option<ProximityGraph>,
	/// Laid-out geometry for `proximity`.
	pub prox_layout:    CfgLayout,
	/// Whether showing proximity/call graph instead of function CFG.
	pub show_proximity: bool,
	/// Pan/zoom camera (reuses `stencil-canvas::Camera`).
	pub camera:         Camera,
	/// Active drag pan start pointer position (view px) and origin.
	pub drag:           Option<(f64, f64, f64, f64)>,
	/// Minimap drag active.
	pub minimap_drag:   bool,
	/// Selected basic block id.
	pub selected_block: Option<u32>,
	/// Selected line index within `selected_block`.
	pub selected_line:  usize,
	/// Hovered edge index `(from, to)`.
	pub hovered_edge:   Option<(u32, u32)>,
	/// Last measured viewport size (px).
	pub viewport:       (f32, f32),
	/// Mounted graph root container.
	pub root:           Option<NodeId>,
	/// Main graph paint canvas node.
	pub canvas:         Option<NodeId>,
	/// Floating glass minimap container node.
	pub minimap:        Option<NodeId>,
	/// Minimap paint surface node.
	pub minimap_canvas: Option<NodeId>,
	/// Empty/loading overlay node inside graph.
	pub empty_node:     Option<NodeId>,
}

impl Default for GraphState {
	fn default() -> Self {
		Self {
			cfg:            None,
			layout:         CfgLayout::default(),
			proximity:      None,
			prox_layout:    CfgLayout::default(),
			show_proximity: false,
			camera:         Camera::default(),
			drag:           None,
			minimap_drag:   false,
			selected_block: None,
			selected_line:  0,
			hovered_edge:   None,
			viewport:       (800.0, 600.0),
			root:           None,
			canvas:         None,
			minimap:        None,
			minimap_canvas: None,
			empty_node:     None,
		}
	}
}

/// State for the synchronized Pseudocode / Decompiler surface.
#[derive(Default)]
pub struct PseudoState {
	/// Currently displayed decompiled function.
	pub func:         Option<DecompiledFunc>,
	/// Function EA currently requested in flight.
	pub loading_ea:   Option<u64>,
	/// Highlighted line indices corresponding to the current synchronized
	/// `cursor_ea`.
	pub synced_lines: HashSet<u32>,
	/// Currently clicked/focused token identifier (for variable/symbol
	/// highlighting).
	pub highlight:    Option<String>,
	/// Active line cursor inside pseudocode.
	pub active_line:  Option<u32>,
	/// Mounted pseudocode container node.
	pub root:         Option<NodeId>,
	/// Header strip node (signature + IL switcher).
	pub head:         Option<NodeId>,
	/// Scrollable code body node.
	pub body:         Option<NodeId>,
	/// Revision counter to avoid redundant DOM rebuilds.
	pub rendered_rev: u64,
	/// Revision counter bumped whenever `func`, `synced_lines`, or `highlight`
	/// changes.
	pub rev:          u64,
}

/// State for the synchronized Hex View surface.
#[derive(Default)]
pub struct HexState {
	/// Currently loaded virtual-address byte window.
	pub chunk:        BytesChunk,
	/// Base EA currently shown at top of hex viewport.
	pub base_ea:      u64,
	/// Whether showing file offsets instead of virtual addresses.
	pub file_offsets: bool,
	/// Selected byte range `(start_ea, end_ea_inclusive)`.
	pub selection:    Option<(u64, u64)>,
	/// Mounted hex container node.
	pub root:         Option<NodeId>,
	/// Scrollable hex body node.
	pub body:         Option<NodeId>,
	/// Revision tracking.
	pub rev:          u64,
	pub rendered_rev: u64,
}

/// State for the left docked Navigator sidebar (all 7 tabs).
#[derive(Default)]
pub struct SidebarState {
	/// Current search/regex filter text.
	pub filter:           String,
	/// Monotonic filter sequence number (discards stale async replies).
	pub filter_seq:       u64,
	/// Active sort key.
	pub sort:             ListSort,
	/// Loaded functions page + total.
	pub functions:        Vec<FunctionInfo>,
	pub functions_total:  u64,
	/// Loaded strings page + total.
	pub strings:          Vec<StringInfo>,
	pub strings_total:    u64,
	/// Loaded types page + total.
	pub types:            Vec<TypeSummary>,
	pub types_total:      u64,
	/// Expanded / selected local type detail.
	pub selected_type:    Option<TypeDetail>,
	/// Loaded imports page + total.
	pub imports:          Vec<ImportInfo>,
	pub imports_total:    u64,
	/// Loaded exports page + total.
	pub exports:          Vec<ExportInfo>,
	pub exports_total:    u64,
	/// Loaded segments.
	pub segments:         Vec<SegmentInfo>,
	/// Selected row index in the current tab.
	pub selected_idx:     usize,
	/// Mounted DOM nodes.
	pub root:             Option<NodeId>,
	pub tabs_row:         Option<NodeId>,
	pub filter_input:     Option<NodeId>,
	pub list_host:        Option<NodeId>,
	pub type_detail_host: Option<NodeId>,
	pub rev:              u64,
	pub rendered_rev:     u64,
}

/// State for the right docked EA Inspector Sheet.
#[derive(Default)]
pub struct InspectorState {
	/// Latest EA info from backend (or synthesized from static fallback).
	pub ea_info:      Option<EaInfo>,
	/// Latest cross-references for current EA.
	pub xrefs:        Option<XrefsResult>,
	/// Mounted DOM nodes.
	pub root:         Option<NodeId>,
	pub body:         Option<NodeId>,
	pub rev:          u64,
	pub rendered_rev: u64,
}

/// One transcript entry in the bottom Python REPL / Output drawer.
#[derive(Clone, Debug)]
pub struct ReplEntry {
	/// Executed Python code.
	pub code:   String,
	/// Captured stdout/stderr.
	pub output: String,
	/// Trailing expression `repr()`, if any.
	pub value:  Option<String>,
	/// Error / traceback, if any.
	pub error:  Option<String>,
}

/// State for the bottom collapsible REPL / Output / Patches drawer.
#[derive(Default)]
pub struct DrawerState {
	/// Current REPL input text.
	pub input:        String,
	/// REPL command history.
	pub history:      Vec<String>,
	/// Transcript entries.
	pub entries:      Vec<ReplEntry>,
	/// Analysis & worker log lines.
	pub logs:         Vec<String>,
	/// Patched bytes list.
	pub patches:      Vec<PatchedByte>,
	/// Mounted DOM nodes.
	pub root:         Option<NodeId>,
	pub tabs:         Option<NodeId>,
	pub body:         Option<NodeId>,
	pub input_node:   Option<NodeId>,
	pub rev:          u64,
	pub rendered_rev: u64,
}

/// Which draggable resize handle is currently being dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeTarget {
	/// Left navigator sidebar ↔ stage divider.
	Side,
	/// Primary ↔ companion split divider inside `.da-stage`.
	Stage,
	/// Stage ↔ right inspector sheet divider.
	Inspector,
	/// Main workspace row ↔ bottom drawer divider.
	Drawer,
}

/// Active pointer-capture drag state for one `.da-resizer` handle.
#[derive(Clone, Copy, Debug)]
pub struct ResizeDrag {
	/// Which divider is being dragged.
	pub target:      ResizeTarget,
	/// Pointer viewport coordinate (`x` for vertical dividers, `y` for
	/// horizontal dividers) at drag start.
	pub start_coord: f32,
	/// Persisted panel size or split ratio at drag start.
	pub start_value: f32,
}

/// Mounted per-pane state for one `DisasmBlock` in Tern's stage.
pub struct DisasmView {
	/// Owning pane id.
	pub id:             u64,
	/// Root `.da-root` node mounted inside `.tn-body`.
	pub root:           NodeId,
	/// Header toolbar `.da-head`.
	pub head:           NodeId,
	/// Header status badge / backend pill.
	pub status_pill:    NodeId,
	/// Header mode segmented host.
	pub mode_host:      NodeId,
	/// Header split toggle button.
	pub split_btn:      NodeId,
	/// Header pane swap button (visible while split is open).
	pub swap_btn:       NodeId,
	/// Header slice selector host (visible for Fat Mach-O).
	pub slice_host:     NodeId,
	/// Header dirty dot & save button.
	pub save_btn:       NodeId,
	/// Navigation band `.da-navband`.
	pub navband_root:   NodeId,
	/// Navigation band paint canvas.
	pub navband_canvas: NodeId,
	/// Navigation band hover readout label.
	pub navband_tip:    NodeId,
	/// Main row `.da-main` (sidebar + stage + inspector).
	pub main_row:       NodeId,
	/// Sidebar ↔ stage draggable resizer.
	pub side_resizer:   NodeId,
	/// Stage `.da-stage` (primary + optional synced split).
	pub stage:          NodeId,
	/// Primary stage slot.
	pub primary_slot:   NodeId,
	/// Primary ↔ split companion draggable resizer.
	pub stage_resizer:  NodeId,
	/// Companion split slot.
	pub split_slot:     NodeId,
	/// Stage ↔ inspector draggable resizer.
	pub insp_resizer:   NodeId,
	/// Main row ↔ bottom drawer draggable resizer.
	pub drawer_resizer: NodeId,
	/// Active resizer pointer drag, if any.
	pub resize_drag:    Option<ResizeDrag>,
	/// Floating glass modal overlay host `.da-modal-host`.
	pub modal_host:     NodeId,
	/// Footer status bar `.da-foot` (current EA, segment, file offset, function,
	/// cursor sync).
	pub foot:           NodeId,

	/// Binary path currently opened.
	pub path:            PathBuf,
	/// Optional raw binary bytes kept for Tier-0 static view & fast local hex.
	pub raw_bytes:       Option<Arc<[u8]>>,
	/// Instant Tier-0 static snapshot.
	pub static_snap:     Option<StaticSnapshot>,
	/// Rich metadata (updated from static snapshot first, then backend
	/// `Opened`).
	pub meta:            BinaryMeta,
	/// Backend connection/analysis phase.
	pub phase:           BackendPhase,
	/// Active backend id once connected.
	pub active_backend:  Option<BackendId>,
	/// Whether the database has unsaved mutations.
	pub dirty:           bool,
	/// Navigation band snapshot.
	pub nav_band:        NavBand,
	/// Hovered EA on navigation band.
	pub nav_hover_ea:    Option<u64>,
	/// Navigation history back stack (`Esc` / `⌘[`).
	pub nav_back:        VecDeque<u64>,
	/// Navigation history forward stack (`⌘]`).
	pub nav_forward:     Vec<u64>,
	/// Current synchronized effective address.
	pub cursor_ea:       u64,
	/// Enclosing function start EA for `cursor_ea`, if known.
	pub current_func_ea: Option<u64>,
	/// Last rendered view arrangement tuple for diff-syncing DOM.
	pub last_layout:     (PrimaryMode, bool, SplitCompanion, SideTab, bool, bool, bool, DrawerTab),
	/// Last rendered modal revision.
	pub modal:           ActiveModal,
	pub modal_rev:       u64,
	pub modal_rendered:  u64,

	/// Sub-view states.
	pub linear:    LinearState,
	pub graph:     GraphState,
	pub pseudo:    PseudoState,
	pub hex:       HexState,
	pub sidebar:   SidebarState,
	pub inspector: InspectorState,
	pub drawer:    DrawerState,
}

impl DisasmView {
	/// Whether keyboard focus is currently inside this block.
	pub fn holds_focus(&self, ui: &Ui<crate::view::Tern>) -> bool {
		ui.focused()
			.is_some_and(|f| f == self.root || ui.ancestors(f).any(|a| a == self.root))
	}

	/// Gives the disassembler workspace keyboard focus.
	pub fn focus(&self, ui: &mut Ui<crate::view::Tern>) {
		ui.focus(self.root);
	}

	/// Pushes `prev_ea` onto the back stack and moves `cursor_ea` to `ea`.
	pub fn record_jump(&mut self, ea: u64) {
		if self.cursor_ea != 0 && self.cursor_ea != ea {
			self.nav_back.push_back(self.cursor_ea);
			while self.nav_back.len() > MAX_NAV_HISTORY {
				self.nav_back.pop_front();
			}
			self.nav_forward.clear();
		}
		self.cursor_ea = ea;
	}

	/// Pops the previous EA from navigation history (`Esc` / `⌘[`).
	pub fn go_back(&mut self) -> Option<u64> {
		let prev = self.nav_back.pop_back()?;
		self.nav_forward.push(self.cursor_ea);
		self.cursor_ea = prev;
		Some(prev)
	}

	/// Pops the next EA from forward history (`⌘]`).
	pub fn go_forward(&mut self) -> Option<u64> {
		let next = self.nav_forward.pop()?;
		self.nav_back.push_back(self.cursor_ea);
		self.cursor_ea = next;
		Some(next)
	}

	/// Finds the enclosing function EA for `ea` using the loaded functions list.
	pub fn find_func_containing(&self, ea: u64) -> Option<u64> {
		for f in &self.sidebar.functions {
			let end = if f.end_ea > f.ea {
				f.end_ea
			} else {
				f.ea.saturating_add(f.size.max(1))
			};
			if ea >= f.ea && ea < end {
				return Some(f.ea);
			}
		}
		None
	}

	/// Formats `ea` with proper hex width (8 digits for 32-bit, 16 or compact
	/// hex for 64-bit).
	pub fn fmt_ea(&self, ea: u64) -> String {
		if self.meta.bitness <= 32 {
			format!("0x{ea:08x}")
		} else {
			format!("0x{ea:x}")
		}
	}

	/// Adds a line to the analysis log drawer.
	pub fn push_log(&mut self, line: impl Into<String>) {
		self.drawer.logs.push(line.into());
		if self.drawer.logs.len() > 2_000 {
			self.drawer.logs.drain(0..500);
		}
		self.drawer.rev = self.drawer.rev.wrapping_add(1);
	}
}
