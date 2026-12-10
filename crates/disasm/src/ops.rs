//! High-level asynchronous operations, replies, and events between UI/daemon
//! callers and the `stencil-disasm` worker supervisor.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
	error::DisasmError,
	types::{
		BackendConfig, BackendId, BinaryMeta, BytesChunk, CfgGraph, DecompiledFunc, EaInfo,
		ExecResult, ExportInfo, FunctionInfo, ImportInfo, LinearMetrics, LinearSlice, ListSort,
		MutationResult, NavBand, OperandRepr, PagedList, PatchedByte, ProgressEvent, ProximityGraph,
		SearchHit, SearchKind, SegmentInfo, StringInfo, TypeDetail, TypeSummary, XrefsResult,
	},
};

/// Request submitted to a running [`crate::supervisor::DisasmSession`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DisasmOp {
	/// Fetch the Navigation Band across the mapped virtual address space.
	NavBand {
		/// Number of horizontal buckets to sample (e.g. 512).
		buckets: u32,
	},
	/// Fetch total virtual row count and per-segment row spans for infinite
	/// scroll.
	LinearMetrics,
	/// Fetch a contiguous window of linear disassembly rows starting at
	/// `start_row`.
	LinearSlice {
		/// 0-based virtual row index.
		start_row: u64,
		/// Number of rows to return.
		count:     u32,
	},
	/// Locate the virtual row index corresponding to effective address `ea`.
	LinearLocate {
		/// Effective address.
		ea: u64,
	},
	/// Fetch the Control-Flow Graph for the function containing `func_ea`.
	Cfg {
		/// Function EA (or any EA inside the function).
		func_ea: u64,
	},
	/// Fetch a Call Graph or Xrefs Proximity Graph around `ea`.
	CallGraph {
		/// Center EA.
		ea:    u64,
		/// Traversal depth (`1..=3`).
		depth: u32,
		/// `"both"`, `"callers"`, or `"callees"`.
		dir:   String,
	},
	/// Decompile the function containing `func_ea` (optionally at a specific IL
	/// level).
	Decompile {
		/// Function EA (or any EA inside the function).
		func_ea:  u64,
		/// Optional IL representation (`"pseudocode"`, `"microcode"`, `"hlil"`,
		/// `"mlil"`, `"llil"`).
		il_level: Option<String>,
	},
	/// Paginated, filterable Functions table.
	ListFunctions {
		/// Start item index.
		offset: u64,
		/// Page size.
		limit:  u32,
		/// Optional case-insensitive substring/regex filter.
		filter: Option<String>,
		/// Sort key.
		sort:   ListSort,
	},
	/// Paginated, filterable Strings table.
	ListStrings {
		/// Start item index.
		offset: u64,
		/// Page size.
		limit:  u32,
		/// Optional filter.
		filter: Option<String>,
		/// Sort key.
		sort:   ListSort,
	},
	/// Paginated, filterable Imports table.
	ListImports {
		/// Start item index.
		offset: u64,
		/// Page size.
		limit:  u32,
		/// Optional filter.
		filter: Option<String>,
	},
	/// Paginated, filterable Exports table.
	ListExports {
		/// Start item index.
		offset: u64,
		/// Page size.
		limit:  u32,
		/// Optional filter.
		filter: Option<String>,
	},
	/// All binary segments / sections.
	ListSegments,
	/// Paginated, filterable Local Types table.
	ListTypes {
		/// Start item index.
		offset: u64,
		/// Page size.
		limit:  u32,
		/// Optional filter.
		filter: Option<String>,
	},
	/// Detailed field layout and C declaration for a named local type.
	TypeDetail {
		/// Type name.
		name: String,
	},
	/// Incoming and outgoing cross-references for `ea`.
	Xrefs {
		/// Effective address.
		ea: u64,
	},
	/// Read `size` raw bytes at virtual address `ea` for synchronized Hex View.
	ReadBytes {
		/// Start EA.
		ea:   u64,
		/// Byte count.
		size: u32,
	},
	/// Contextual address details for the right Inspector Sheet.
	EaInfo {
		/// Effective address.
		ea: u64,
	},
	/// Search binary by text, hex byte sequence, or immediate value.
	Search {
		/// Search kind.
		kind:  SearchKind,
		/// Search query.
		query: String,
		/// Maximum hits to return.
		limit: u32,
	},
	/// List all patched bytes recorded in the database.
	PatchedBytes,
	/// Rename symbol / function / global at `target` (hex EA string or symbol
	/// name).
	Rename {
		/// Target EA or symbol.
		target: String,
		/// New name.
		name:   String,
	},
	/// Rename a decompiler local variable or parameter inside `func_ea`.
	RenameLvar {
		/// Function EA.
		func_ea:  u64,
		/// Existing variable name.
		old_name: String,
		/// Replacement variable name.
		new_name: String,
	},
	/// Set a regular, repeatable, anterior, posterior, or pseudocode comment.
	Comment {
		/// Effective address.
		ea:         u64,
		/// Comment body (empty clears it).
		text:       String,
		/// Repeatable comment flag.
		repeatable: bool,
		/// Optional comment slot (`"regular"`, `"repeatable"`, `"anterior"`,
		/// `"posterior"`, `"pseudo"`).
		kind:       Option<String>,
	},
	/// Apply a C type or function prototype declaration at `target`.
	SetType {
		/// Target EA or symbol.
		target: String,
		/// C declaration string.
		decl:   String,
	},
	/// Add or update a local struct / union / enum / typedef from a C
	/// declaration.
	UpsertType {
		/// C declaration string.
		decl: String,
	},
	/// Delete a named local type.
	DeleteType {
		/// Type name.
		name: String,
	},
	/// Convert bytes at `ea` into code instructions (`C`).
	MakeCode {
		/// Effective address.
		ea: u64,
	},
	/// Convert bytes at `ea` into a data item of `size` bytes (1, 2, 4, or 8;
	/// `D`).
	MakeData {
		/// Effective address.
		ea:   u64,
		/// Data item width in bytes (`1`, `2`, `4`, `8`).
		size: u32,
	},
	/// Convert bytes at `ea` into a string literal (`A`).
	MakeString {
		/// Effective address.
		ea: u64,
	},
	/// Convert data at `ea` into an array of `count` elements.
	MakeArray {
		/// Effective address.
		ea:    u64,
		/// Element count.
		count: u32,
	},
	/// Undefine item at `ea` back to unexplored bytes (`U`).
	Undefine {
		/// Effective address.
		ea: u64,
	},
	/// Create a function starting at `ea` (`P`).
	MakeFunction {
		/// Effective address.
		ea: u64,
	},
	/// Change operand display representation (`H`/`R`/`O`).
	SetOperandRepr {
		/// Instruction EA.
		ea:       u64,
		/// 0-based operand index.
		op_index: u32,
		/// Desired representation.
		repr:     OperandRepr,
	},
	/// Patch raw bytes at `ea`.
	PatchBytes {
		/// Start EA.
		ea:    u64,
		/// Replacement byte values.
		bytes: Vec<u8>,
	},
	/// Undo the most recent database transaction.
	Undo,
	/// Redo the most recently undone database transaction.
	Redo,
	/// Execute a Python snippet in the worker's live REPL namespace.
	Exec {
		/// Python source code.
		code: String,
	},
	/// Persist database changes to disk (`⌘S`).
	Save,
	/// Close the worker cleanly (optionally saving first).
	Close {
		/// Whether to save dirty changes before exiting.
		save: bool,
	},
}

/// Typed reply payload for a completed [`DisasmOp`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum DisasmReply {
	/// Navigation band buckets and segments.
	NavBand(NavBand),
	/// Linear virtual-row metrics.
	LinearMetrics(LinearMetrics),
	/// Windowed linear disassembly rows.
	LinearSlice(LinearSlice),
	/// Virtual row index for a queried EA (`None` if out of range).
	LinearLocate(Option<u64>),
	/// Control-flow graph for a function.
	Cfg(CfgGraph),
	/// Call graph or xrefs proximity graph.
	CallGraph(ProximityGraph),
	/// Decompiled pseudocode / IL.
	Decompile(DecompiledFunc),
	/// Paginated functions list.
	Functions(PagedList<FunctionInfo>),
	/// Paginated strings list.
	Strings(PagedList<StringInfo>),
	/// Paginated imports list.
	Imports(PagedList<ImportInfo>),
	/// Paginated exports list.
	Exports(PagedList<ExportInfo>),
	/// All segments.
	Segments(Vec<SegmentInfo>),
	/// Paginated local types list.
	Types(PagedList<TypeSummary>),
	/// Local type layout & C declaration.
	TypeDetail(TypeDetail),
	/// Cross-references to & from an EA.
	Xrefs(XrefsResult),
	/// Raw virtual memory bytes.
	Bytes(BytesChunk),
	/// Contextual address details for inspector sheet.
	EaInfo(EaInfo),
	/// Search results.
	Search(Vec<SearchHit>),
	/// Patched bytes list.
	PatchedBytes(Vec<PatchedByte>),
	/// Database mutation outcome + invalidation hints.
	Mutation(MutationResult),
	/// Python REPL execution output.
	Exec(ExecResult),
	/// Database save confirmation.
	Saved {
		/// Saved database path.
		path: String,
	},
	/// Clean worker close confirmation.
	Closed,
}

/// Parameters for opening a binary or database in a
/// [`crate::supervisor::DisasmSession`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenOptions {
	/// Path to the executable or `.i64`/`.idb`/`.bndb` database.
	pub path:       PathBuf,
	/// Optional universal Mach-O slice architecture (e.g. `"arm64"`,
	/// `"x86_64"`).
	pub slice_arch: Option<String>,
	/// Optional explicit backend override for this session.
	pub backend:    Option<BackendId>,
	/// Backend discovery & store configuration.
	pub config:     BackendConfig,
}

/// Events streamed from the background supervisor thread back to the UI/daemon.
#[derive(Debug)]
pub enum DisasmEvent {
	/// Provisioning, startup, or auto-analysis progress update.
	Progress(ProgressEvent),
	/// Backend worker finished opening and auto-analyzing the binary.
	Opened {
		/// Rich metadata reported by the backend.
		meta:  BinaryMeta,
		/// Whether the database has unsaved state (e.g. freshly analyzed).
		dirty: bool,
	},
	/// Backend failed to start or open the binary (UI stays in Tier-0 static
	/// mode).
	OpenFailed {
		/// Human-readable error message.
		message: String,
	},
	/// Answer to a previously submitted [`DisasmOp`] ticket.
	Reply {
		/// Ticket returned by `submit`.
		ticket: u64,
		/// Operation result.
		result: Result<DisasmReply, DisasmError>,
		/// Latest dirty flag reported by the worker.
		dirty:  bool,
	},
	/// Periodic or idle autosave completed.
	AutoSaved {
		/// Path saved.
		path: String,
	},
	/// Worker process exited unexpectedly.
	WorkerExited {
		/// Exit diagnostic message.
		message: String,
	},
}
