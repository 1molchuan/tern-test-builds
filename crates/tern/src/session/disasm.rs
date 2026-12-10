//! Disassembler blocks: panes holding a binary analysis workspace
//! (infinite-scroll disassembly, CFG graph mode, synced pseudocode, strings,
//! types, imports/exports, synchronized hex, xrefs, navigation band, and live
//! Python REPL) among the terminals.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use stencil_disasm::BackendId;

use super::{Body, Pane, Session, file::Where, hosts};

/// Primary surface shown in the main stage of a disassembler block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrimaryMode {
	/// Virtualized infinite-scroll linear disassembly.
	#[default]
	Linear,
	/// Interactive CFG graph mode (basic blocks + orthogonal edges).
	Graph,
	/// Full-stage Pseudocode / decompiler view.
	Pseudo,
	/// Synchronized Hex view.
	Hex,
}

impl PrimaryMode {
	/// Display label for the header segmented control.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Linear => "Disasm",
			Self::Graph => "Graph",
			Self::Pseudo => "Pseudo",
			Self::Hex => "Hex",
		}
	}

	/// Slug for DOM attributes.
	pub const fn code(self) -> &'static str {
		match self {
			Self::Linear => "linear",
			Self::Graph => "graph",
			Self::Pseudo => "pseudo",
			Self::Hex => "hex",
		}
	}
}

/// Companion split view shown beside the primary surface when split-sync is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitCompanion {
	/// Synchronized Pseudocode / decompiler beside Disasm/Graph.
	#[default]
	Pseudo,
	/// Synchronized Hex view beside Disasm/Graph.
	Hex,
	/// Call Graph / Xrefs Proximity Graph.
	CallGraph,
}

/// Active tab in the left docked Navigator sidebar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SideTab {
	/// Functions list.
	#[default]
	Functions,
	/// Strings list.
	Strings,
	/// Local types (structs, unions, enums, typedefs).
	Types,
	/// Imported symbols.
	Imports,
	/// Exported symbols / entry points.
	Exports,
	/// Segments / sections.
	Segments,
	/// User bookmarks & patched bytes.
	Bookmarks,
}

impl SideTab {
	/// All tabs in sidebar order.
	pub const ALL: [Self; 7] = [
		Self::Functions,
		Self::Strings,
		Self::Types,
		Self::Imports,
		Self::Exports,
		Self::Segments,
		Self::Bookmarks,
	];

	/// Short label shown in the compact tab strip.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Functions => "Funcs",
			Self::Strings => "Strings",
			Self::Types => "Types",
			Self::Imports => "Imports",
			Self::Exports => "Exports",
			Self::Segments => "Segs",
			Self::Bookmarks => "Marks",
		}
	}

	/// Slug for DOM attributes.
	pub const fn code(self) -> &'static str {
		match self {
			Self::Functions => "functions",
			Self::Strings => "strings",
			Self::Types => "types",
			Self::Imports => "imports",
			Self::Exports => "exports",
			Self::Segments => "segments",
			Self::Bookmarks => "bookmarks",
		}
	}
}

/// Active tab in the bottom collapsible drawer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawerTab {
	/// Live backend Python REPL (`exec`).
	#[default]
	Repl,
	/// Analysis log / output transcript.
	Log,
	/// Patched bytes summary.
	Patches,
}

/// A persisted user bookmark at an effective address.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
	/// Effective address.
	pub ea:   u64,
	/// Short user note.
	pub note: String,
}

/// Default left navigator sidebar width (px).
pub const DEFAULT_SIDE_WIDTH: f32 = 264.0;
/// Default primary/split ratio when the companion split is open.
pub const DEFAULT_SPLIT_RATIO: f32 = 0.55;
/// Default right inspector sheet width (px).
pub const DEFAULT_INSPECTOR_WIDTH: f32 = 296.0;
/// Default bottom drawer height (px).
pub const DEFAULT_DRAWER_HEIGHT: f32 = 190.0;

/// Session-persisted state for a binary analysis block.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisasmBlock {
	/// Path to the binary or `.i64`/`.idb`/`.bndb` database.
	pub path:            PathBuf,
	/// Optional universal Mach-O slice arch (`"arm64"`, `"x86_64"`, etc.).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub slice_arch:      Option<String>,
	/// Optional explicit backend override for this block (`None` = use global
	/// preference).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub backend:         Option<BackendId>,
	/// Active primary view mode.
	#[serde(default)]
	pub mode:            PrimaryMode,
	/// Whether the synchronized companion split is visible.
	#[serde(default = "default_true")]
	pub split_open:      bool,
	/// What the companion split shows.
	#[serde(default)]
	pub split_companion: SplitCompanion,
	/// Primary pane width fraction (`0.2..=0.8`) when split is open.
	#[serde(default = "default_split_ratio")]
	pub split_ratio:     f32,
	/// Whether primary and split companion panes are visually swapped
	/// (`flex-direction: row-reverse` on `.da-stage`).
	#[serde(default)]
	pub split_swapped:   bool,
	/// Active tab in the left navigator sidebar.
	#[serde(default)]
	pub side_tab:        SideTab,
	/// Whether the left navigator sidebar is collapsed to its icon rail.
	#[serde(default)]
	pub side_collapsed:  bool,
	/// Left navigator width in CSS px.
	#[serde(default = "default_side_width")]
	pub side_width:      f32,
	/// Whether the right inspector sheet is open.
	#[serde(default)]
	pub inspector_open:  bool,
	/// Right inspector width in CSS px.
	#[serde(default = "default_inspector_width")]
	pub inspector_width: f32,
	/// Whether the bottom REPL / Output drawer is open.
	#[serde(default)]
	pub drawer_open:     bool,
	/// Active bottom drawer tab.
	#[serde(default)]
	pub drawer_tab:      DrawerTab,
	/// Bottom drawer height in CSS px.
	#[serde(default = "default_drawer_height")]
	pub drawer_height:   f32,
	/// Current synchronized effective address cursor.
	#[serde(default)]
	pub cursor_ea:       u64,
	/// Whether raw opcode bytes are shown in Linear Disassembly.
	#[serde(default = "default_true")]
	pub show_bytes:      bool,
	/// Whether demangled names are shown.
	#[serde(default = "default_true")]
	pub demangle:        bool,
	/// Preferred decompiler IL level (`"pseudocode"`, `"hlil"`, `"mlil"`,
	/// `"llil"`, `"microcode"`).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub il_level:        Option<String>,
	/// Saved address bookmarks.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub bookmarks:       Vec<Bookmark>,
}

const fn default_true() -> bool {
	true
}

const fn default_split_ratio() -> f32 {
	DEFAULT_SPLIT_RATIO
}

const fn default_side_width() -> f32 {
	DEFAULT_SIDE_WIDTH
}

const fn default_inspector_width() -> f32 {
	DEFAULT_INSPECTOR_WIDTH
}

const fn default_drawer_height() -> f32 {
	DEFAULT_DRAWER_HEIGHT
}

impl DisasmBlock {
	/// Creates a new disassembler block targeting `path` using defaults from
	/// `settings`.
	pub fn new(
		path: PathBuf,
		slice_arch: Option<String>,
		settings: &crate::settings::disasm::DisasmSettings,
	) -> Self {
		let mode = match settings.default_view {
			crate::settings::disasm::DefaultDisasmView::Linear => PrimaryMode::Linear,
			crate::settings::disasm::DefaultDisasmView::Graph => PrimaryMode::Graph,
		};
		Self {
			path,
			slice_arch,
			backend: None,
			mode,
			split_open: settings.split_pseudocode,
			split_companion: SplitCompanion::Pseudo,
			split_ratio: DEFAULT_SPLIT_RATIO,
			split_swapped: false,
			side_tab: SideTab::Functions,
			side_collapsed: false,
			side_width: DEFAULT_SIDE_WIDTH,
			inspector_open: false,
			inspector_width: DEFAULT_INSPECTOR_WIDTH,
			drawer_open: false,
			drawer_tab: DrawerTab::Repl,
			drawer_height: DEFAULT_DRAWER_HEIGHT,
			cursor_ea: 0,
			show_bytes: settings.show_bytes,
			demangle: settings.demangle_names,
			il_level: None,
			bookmarks: Vec::new(),
		}
	}

	/// Display file name for headers and tabs.
	pub fn name(&self) -> &str {
		self
			.path
			.file_name()
			.and_then(|n| n.to_str())
			.unwrap_or("Binary")
	}

	/// Clamped primary pane fraction (`0.2..=0.8`) when split is open.
	pub const fn clamped_split_ratio(&self) -> f32 {
		self.split_ratio.clamp(0.2, 0.8)
	}

	/// Effective `(linear, graph, pseudo, hex)` visibility flags for the
	/// current `(mode, split_open, split_companion)` layout.
	///
	/// When `split_open` is `false`, strictly one surface is visible and fills
	/// 100% of `.da-stage`. When `split_open` is `true`, `primary_slot` always
	/// displays `Linear` or `Graph` and `split_slot` always displays `Pseudo`
	/// or `Hex` (preventing empty or duplicate slots).
	pub const fn visible_surfaces(&self) -> (bool, bool, bool, bool) {
		if !self.split_open {
			return (
				matches!(self.mode, PrimaryMode::Linear),
				matches!(self.mode, PrimaryMode::Graph),
				matches!(self.mode, PrimaryMode::Pseudo),
				matches!(self.mode, PrimaryMode::Hex),
			);
		}
		let graph = matches!(self.mode, PrimaryMode::Graph);
		let linear = !graph;
		let hex = match self.mode {
			PrimaryMode::Hex => true,
			PrimaryMode::Pseudo => false,
			PrimaryMode::Linear | PrimaryMode::Graph => {
				matches!(self.split_companion, SplitCompanion::Hex)
			},
		};
		let pseudo = !hex;
		(linear, graph, pseudo, hex)
	}
}

impl Pane {
	/// A disassembler block in `cwd`.
	pub(super) fn disasm_block(id: u64, cwd: PathBuf, block: DisasmBlock) -> Self {
		Self { body: Body::Disasm(Box::new(block)), ..Self::new(id, cwd, None) }
	}

	/// A disassembler block's state, if this pane is one.
	pub fn disasm(&self) -> Option<&DisasmBlock> {
		match &self.body {
			Body::Disasm(block) => Some(block),
			_ => None,
		}
	}

	/// A disassembler block's state, mutably.
	pub fn disasm_mut(&mut self) -> Option<&mut DisasmBlock> {
		match &mut self.body {
			Body::Disasm(block) => Some(block),
			_ => None,
		}
	}
}

impl Session {
	/// Finds an existing disassembler block on `host` in a tab already showing
	/// `path` (and `slice_arch`).
	pub fn disasm_showing(
		&self,
		host: hosts::HostId,
		path: &Path,
		slice_arch: Option<&str>,
	) -> Option<u64> {
		self
			.tabs
			.iter()
			.flat_map(super::Tab::blocks)
			.filter(|&id| hosts::host_of(id) == host)
			.find(|&id| {
				self
					.pane(id)
					.and_then(Pane::disasm)
					.is_some_and(|b| b.path == path && b.slice_arch.as_deref() == slice_arch)
			})
	}

	/// Opens a disassembler block on `host` at `how`; returns the pane id.
	pub fn open_disasm(&mut self, host: hosts::HostId, block: DisasmBlock, how: Where) -> u64 {
		let reuse = matches!(how, Where::Default | Where::Preview | Where::Replace(_));
		if reuse && let Some(id) = self.disasm_showing(host, &block.path, block.slice_arch.as_deref())
		{
			self.focus(id);
			return id;
		}
		if self.current_host() != host {
			self.switch_host(host);
		}
		let cwd = block
			.path
			.parent()
			.filter(|p| !p.as_os_str().is_empty())
			.map_or_else(|| self.start_dir(), Path::to_path_buf);
		let focus = self.focus_id();
		let id = self.id_on(host);
		self.push_pane(Pane::disasm_block(id, cwd, block));
		self.put(focus, id, how);
		id
	}
}
