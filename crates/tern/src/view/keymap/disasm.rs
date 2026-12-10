//! Disassembler block chords: the `disasm.ID` keymap actions, which run in the
//! focused disassembler block (`crate::view::disasm`) and list in the palette
//! while one has focus.
//!
//! The keys follow IDA Pro muscle memory and apply while a disassembler block
//! has focus outside its text fields and floating modals; there the fields keep
//! them, and outside a disassembler block they reach whatever has focus, so the
//! single-letter keys never reach a terminal.
//!
//! | keys | action |
//! |---|---|
//! | G | jump to address |
//! | Esc, ⌥← / ⌥→ | navigate back / forward |
//! | X / ⌃X | cross-references to / from address |
//! | ⌘F, ⌥T / ⌥B / ⌥I | search text / bytes / immediate |
//! | ⌃T / ⌥C / ⌥D / ⌥U | find next / next code / next data / next unexplored |
//! | ⇧/ | expression calculator |
//! | M, ⌥M / ⌃M | toggle bookmark / jump to bookmark |
//! | N / Y | rename symbol / set C type |
//! | ⇧; / ; | comment / repeatable comment |
//! | C / D / A / ⇧8 / P / ⌥P / U | make code, data, string, array, function, edit function, undefine |
//! | ⌥Q / ⌥K | declare struct variable / function stack frame |
//! | H / Q / B / R / O / T / K / ⇧− / ⇧` | operand hex, decimal, binary, char, offset, struct offset, stack var, negate, invert |
//! | F5, ⇥ / \ | decompile function / toggle hide casts |
//! | ⌃F9 / ⌥F7 | load C header file / run script |
//! | ⌘S / ⌘Z / ⇧⌘Z (PCs: Ctrl+Y) | save database / undo / redo |
//! | Space / [ / ] | toggle graph view / sidebar / inspector |
//! | ⇧F4 / ⇧F12 / ⇧F1 / ⇧F7 | open names, strings, local types, segments |

use std::borrow::Cow;

/// A disassembler block action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Chord {
	// Navigation
	/// Jump to an address or symbol.
	Jump,
	/// Navigate back in address history.
	Back,
	/// Navigate forward in address history.
	Forward,
	/// Show cross-references to the current address.
	XrefsTo,
	/// Show cross-references from the current address.
	XrefsFrom,
	/// Open the cross-references tree.
	XrefsTree,
	/// Open the call graph for the current function.
	CallGraph,
	/// Jump to the binary's entry point.
	EntryPoint,
	/// Search for text or symbols.
	SearchText,
	/// Search for a sequence of bytes.
	SearchBytes,
	/// Search for an immediate constant value.
	SearchImmediate,
	/// Repeat the last search.
	FindNext,
	/// Find the next code item.
	FindNextCode,
	/// Find the next data item.
	FindNextData,
	/// Find the next unexplored byte.
	FindNextUnexplored,
	/// Open the expression calculator.
	Calculator,
	/// Add or remove a bookmark at the current address.
	Bookmark,
	/// Jump to a bookmarked address.
	JumpBookmark,

	// Editing & Definition
	/// Rename the symbol or local variable under the cursor.
	Rename,
	/// Set the C type declaration at the current address.
	SetType,
	/// Edit the regular comment at the current address.
	Comment,
	/// Edit the repeatable comment at the current address.
	RepeatableComment,
	/// Add or edit anterior comment lines above the current address.
	AnteriorComment,
	/// Add or edit posterior comment lines below the current address.
	PosteriorComment,
	/// Convert bytes at the current address into code.
	MakeCode,
	/// Convert bytes at the current address into data.
	MakeData,
	/// Convert bytes at the current address into a string literal.
	MakeString,
	/// Convert the data item at the current address into an array.
	MakeArray,
	/// Create a function starting at the current address.
	MakeFunction,
	/// Edit the bounds and attributes of the current function.
	EditFunction,
	/// Delete the current function definition.
	DeleteFunction,
	/// Undefine the item at the current address back to raw bytes.
	Undefine,
	/// Apply a structure type at the current address.
	DeclareStructVar,
	/// Open the current function's stack frame layout.
	StackFrame,
	/// Format the selected operand as hexadecimal.
	OpHex,
	/// Format the selected operand as decimal.
	OpDecimal,
	/// Format the selected operand as binary.
	OpBinary,
	/// Format the selected operand as a character constant.
	OpChar,
	/// Format the selected operand as an address offset.
	OpOffset,
	/// Format the selected operand as a structure field offset.
	OpStructOffset,
	/// Format the selected operand as an enumeration constant.
	OpEnum,
	/// Format the selected operand as a stack variable reference.
	OpStackVar,
	/// Negate the sign of the selected operand.
	OpNegate,
	/// Bitwise-invert the selected operand.
	OpInvert,

	// Decompiler
	/// Decompile the current function into pseudocode.
	Decompile,
	/// Show or hide type casts in the decompiler output.
	ToggleHideCasts,
	/// Map a local variable to another variable in the decompiler.
	MapLvar,
	/// Reset decompiler state and re-decompile the current function.
	ResetDecompiler,
	/// Copy pseudocode comments back to the disassembly listing.
	CopyPseudoComments,

	// Patching & Analysis
	/// Patch raw bytes at the current address.
	PatchBytes,
	/// Assemble an instruction at the current address.
	Assemble,
	/// Revert patched bytes at the current address to their original values.
	RevertPatch,
	/// Open the patched bytes drawer.
	PatchedBytes,
	/// Rebase the program to a new base address.
	RebaseProgram,
	/// Re-run auto-analysis across the binary.
	Reanalyze,
	/// Parse a C header file into local types.
	LoadHeader,
	/// Export the disassembly, pseudocode, or patched binary to a file.
	ExportFile,
	/// Run a Python analysis script.
	RunScript,
	/// Save the analysis database.
	Save,
	/// Undo the last analysis mutation.
	Undo,
	/// Redo the last undone analysis mutation.
	Redo,

	// View & Layout
	/// Switch between linear disassembly and control-flow graph view.
	ToggleGraph,
	/// Open or close the synchronized split companion pane.
	ToggleSplit,
	/// Switch the split companion between horizontal and vertical layout.
	ToggleSplitDirection,
	/// Swap the primary and companion split panes.
	SwapPanes,
	/// Show or hide the left navigator sidebar.
	ToggleSidebar,
	/// Show or hide the right EA inspector sheet.
	ToggleInspector,
	/// Show or hide the bottom Python REPL drawer.
	ToggleRepl,
	/// Switch the primary surface to Linear disassembly.
	ShowLinear,
	/// Switch the primary surface to Control-Flow Graph.
	ShowGraph,
	/// Switch the primary surface to Pseudocode.
	ShowPseudo,
	/// Switch the primary surface to Hex dump.
	ShowHex,
	/// Open the Names / Functions navigator tab.
	OpenNames,
	/// Open the Strings navigator tab.
	OpenStrings,
	/// Open the Local Types navigator tab.
	OpenTypes,
	/// Open the Segments navigator tab.
	OpenSegments,
	/// Open the Analysis Problems list.
	OpenProblems,
}

/// Every default binding: keys as [`super::DEFAULTS`] spells them (`pc:`
/// and `apple:` rows too) with their chord.
const DEFAULTS: &[(&str, Chord)] = &[
	// Navigation
	("g", Chord::Jump),
	("escape", Chord::Back),
	("alt+left", Chord::Back),
	("alt+right", Chord::Forward),
	("x", Chord::XrefsTo),
	("ctrl+x", Chord::XrefsFrom),
	("cmd+f", Chord::SearchText),
	("alt+t", Chord::SearchText),
	("alt+b", Chord::SearchBytes),
	("alt+i", Chord::SearchImmediate),
	("ctrl+t", Chord::FindNext),
	("alt+c", Chord::FindNextCode),
	("alt+d", Chord::FindNextData),
	("alt+u", Chord::FindNextUnexplored),
	("shift+/", Chord::Calculator),
	("m", Chord::Bookmark),
	("alt+m", Chord::Bookmark),
	("ctrl+m", Chord::JumpBookmark),
	// Editing & Definition
	("n", Chord::Rename),
	("y", Chord::SetType),
	("shift+;", Chord::Comment),
	(";", Chord::RepeatableComment),
	("c", Chord::MakeCode),
	("d", Chord::MakeData),
	("a", Chord::MakeString),
	("shift+8", Chord::MakeArray),
	("p", Chord::MakeFunction),
	("alt+p", Chord::EditFunction),
	("u", Chord::Undefine),
	("alt+q", Chord::DeclareStructVar),
	("alt+k", Chord::StackFrame),
	("h", Chord::OpHex),
	("q", Chord::OpDecimal),
	("b", Chord::OpBinary),
	("r", Chord::OpChar),
	("o", Chord::OpOffset),
	("t", Chord::OpStructOffset),
	("k", Chord::OpStackVar),
	("shift+-", Chord::OpNegate),
	("shift+`", Chord::OpInvert),
	// Decompiler
	("f5", Chord::Decompile),
	("tab", Chord::Decompile),
	("\\", Chord::ToggleHideCasts),
	// Patching & Analysis
	("ctrl+f9", Chord::LoadHeader),
	("alt+f7", Chord::RunScript),
	("cmd+s", Chord::Save),
	("cmd+z", Chord::Undo),
	("apple:shift+cmd+z", Chord::Redo),
	("pc:ctrl+y", Chord::Redo),
	// View & Layout
	("space", Chord::ToggleGraph),
	("[", Chord::ToggleSidebar),
	("]", Chord::ToggleInspector),
	("shift+f4", Chord::OpenNames),
	("shift+f12", Chord::OpenStrings),
	("shift+f1", Chord::OpenTypes),
	("shift+f7", Chord::OpenSegments),
];

/// Every default binding: keys as [`super::DEFAULTS`] spells them (`pc:`
/// and `apple:` rows too) with their chord.
pub fn defaults() -> impl Iterator<Item = (&'static str, Chord)> {
	DEFAULTS.iter().copied()
}

impl Chord {
	/// Every chord, in palette order.
	pub fn all() -> Vec<Self> {
		vec![
			// Navigation
			Self::Jump,
			Self::Back,
			Self::Forward,
			Self::XrefsTo,
			Self::XrefsFrom,
			Self::XrefsTree,
			Self::CallGraph,
			Self::EntryPoint,
			Self::SearchText,
			Self::SearchBytes,
			Self::SearchImmediate,
			Self::FindNext,
			Self::FindNextCode,
			Self::FindNextData,
			Self::FindNextUnexplored,
			Self::Calculator,
			Self::Bookmark,
			Self::JumpBookmark,
			// Editing & Definition
			Self::Rename,
			Self::SetType,
			Self::Comment,
			Self::RepeatableComment,
			Self::AnteriorComment,
			Self::PosteriorComment,
			Self::MakeCode,
			Self::MakeData,
			Self::MakeString,
			Self::MakeArray,
			Self::MakeFunction,
			Self::EditFunction,
			Self::DeleteFunction,
			Self::Undefine,
			Self::DeclareStructVar,
			Self::StackFrame,
			Self::OpHex,
			Self::OpDecimal,
			Self::OpBinary,
			Self::OpChar,
			Self::OpOffset,
			Self::OpStructOffset,
			Self::OpEnum,
			Self::OpStackVar,
			Self::OpNegate,
			Self::OpInvert,
			// Decompiler
			Self::Decompile,
			Self::ToggleHideCasts,
			Self::MapLvar,
			Self::ResetDecompiler,
			Self::CopyPseudoComments,
			// Patching & Analysis
			Self::PatchBytes,
			Self::Assemble,
			Self::RevertPatch,
			Self::PatchedBytes,
			Self::RebaseProgram,
			Self::Reanalyze,
			Self::LoadHeader,
			Self::ExportFile,
			Self::RunScript,
			Self::Save,
			Self::Undo,
			Self::Redo,
			// View & Layout
			Self::ToggleGraph,
			Self::ToggleSplit,
			Self::ToggleSplitDirection,
			Self::SwapPanes,
			Self::ToggleSidebar,
			Self::ToggleInspector,
			Self::ToggleRepl,
			Self::ShowLinear,
			Self::ShowGraph,
			Self::ShowPseudo,
			Self::ShowHex,
			Self::OpenNames,
			Self::OpenStrings,
			Self::OpenTypes,
			Self::OpenSegments,
			Self::OpenProblems,
		]
	}

	/// Its name after `disasm.` (`jump`, `xrefs_to`, `toggle_hide_casts`).
	pub const fn id(self) -> &'static str {
		match self {
			// Navigation
			Self::Jump => "jump",
			Self::Back => "back",
			Self::Forward => "forward",
			Self::XrefsTo => "xrefs_to",
			Self::XrefsFrom => "xrefs_from",
			Self::XrefsTree => "xrefs_tree",
			Self::CallGraph => "call_graph",
			Self::EntryPoint => "entry_point",
			Self::SearchText => "search_text",
			Self::SearchBytes => "search_bytes",
			Self::SearchImmediate => "search_immediate",
			Self::FindNext => "find_next",
			Self::FindNextCode => "find_next_code",
			Self::FindNextData => "find_next_data",
			Self::FindNextUnexplored => "find_next_unexplored",
			Self::Calculator => "calculator",
			Self::Bookmark => "bookmark",
			Self::JumpBookmark => "jump_bookmark",
			// Editing & Definition
			Self::Rename => "rename",
			Self::SetType => "set_type",
			Self::Comment => "comment",
			Self::RepeatableComment => "repeatable_comment",
			Self::AnteriorComment => "anterior_comment",
			Self::PosteriorComment => "posterior_comment",
			Self::MakeCode => "make_code",
			Self::MakeData => "make_data",
			Self::MakeString => "make_string",
			Self::MakeArray => "make_array",
			Self::MakeFunction => "make_function",
			Self::EditFunction => "edit_function",
			Self::DeleteFunction => "delete_function",
			Self::Undefine => "undefine",
			Self::DeclareStructVar => "declare_struct_var",
			Self::StackFrame => "stack_frame",
			Self::OpHex => "op_hex",
			Self::OpDecimal => "op_decimal",
			Self::OpBinary => "op_binary",
			Self::OpChar => "op_char",
			Self::OpOffset => "op_offset",
			Self::OpStructOffset => "op_struct_offset",
			Self::OpEnum => "op_enum",
			Self::OpStackVar => "op_stack_var",
			Self::OpNegate => "op_negate",
			Self::OpInvert => "op_invert",
			// Decompiler
			Self::Decompile => "decompile",
			Self::ToggleHideCasts => "toggle_hide_casts",
			Self::MapLvar => "map_lvar",
			Self::ResetDecompiler => "reset_decompiler",
			Self::CopyPseudoComments => "copy_pseudo_comments",
			// Patching & Analysis
			Self::PatchBytes => "patch_bytes",
			Self::Assemble => "assemble",
			Self::RevertPatch => "revert_patch",
			Self::PatchedBytes => "patched_bytes",
			Self::RebaseProgram => "rebase_program",
			Self::Reanalyze => "reanalyze",
			Self::LoadHeader => "load_header",
			Self::ExportFile => "export_file",
			Self::RunScript => "run_script",
			Self::Save => "save",
			Self::Undo => "undo",
			Self::Redo => "redo",
			// View & Layout
			Self::ToggleGraph => "toggle_graph",
			Self::ToggleSplit => "toggle_split",
			Self::ToggleSplitDirection => "toggle_split_direction",
			Self::SwapPanes => "swap_panes",
			Self::ToggleSidebar => "toggle_sidebar",
			Self::ToggleInspector => "toggle_inspector",
			Self::ToggleRepl => "toggle_repl",
			Self::ShowLinear => "show_linear",
			Self::ShowGraph => "show_graph",
			Self::ShowPseudo => "show_pseudo",
			Self::ShowHex => "show_hex",
			Self::OpenNames => "open_names",
			Self::OpenStrings => "open_strings",
			Self::OpenTypes => "open_types",
			Self::OpenSegments => "open_segments",
			Self::OpenProblems => "open_problems",
		}
	}

	/// The chord [`Chord::id`] names.
	pub fn from_id(id: &str) -> Option<Self> {
		Self::all().into_iter().find(|c| c.id() == id)
	}

	/// What the palette and the Keyboard page call it.
	pub fn label(self) -> Cow<'static, str> {
		Cow::Borrowed(match self {
			// Navigation
			Self::Jump => "Jump to address…",
			Self::Back => "Navigate back",
			Self::Forward => "Navigate forward",
			Self::XrefsTo => "Cross-references to…",
			Self::XrefsFrom => "Cross-references from…",
			Self::XrefsTree => "Cross-references tree",
			Self::CallGraph => "Call graph",
			Self::EntryPoint => "Jump to entry point",
			Self::SearchText => "Search text…",
			Self::SearchBytes => "Search bytes…",
			Self::SearchImmediate => "Search immediate…",
			Self::FindNext => "Find next",
			Self::FindNextCode => "Find next code",
			Self::FindNextData => "Find next data",
			Self::FindNextUnexplored => "Find next unexplored",
			Self::Calculator => "Expression calculator…",
			Self::Bookmark => "Toggle bookmark",
			Self::JumpBookmark => "Jump to bookmark…",
			// Editing & Definition
			Self::Rename => "Rename symbol…",
			Self::SetType => "Set type…",
			Self::Comment => "Add or edit comment…",
			Self::RepeatableComment => "Add or edit repeatable comment…",
			Self::AnteriorComment => "Add anterior comment…",
			Self::PosteriorComment => "Add posterior comment…",
			Self::MakeCode => "Make code",
			Self::MakeData => "Make data",
			Self::MakeString => "Make string",
			Self::MakeArray => "Make array…",
			Self::MakeFunction => "Make function",
			Self::EditFunction => "Edit function…",
			Self::DeleteFunction => "Delete function",
			Self::Undefine => "Undefine item",
			Self::DeclareStructVar => "Declare struct variable…",
			Self::StackFrame => "View stack frame",
			Self::OpHex => "Operand as hexadecimal",
			Self::OpDecimal => "Operand as decimal",
			Self::OpBinary => "Operand as binary",
			Self::OpChar => "Operand as character",
			Self::OpOffset => "Operand as offset",
			Self::OpStructOffset => "Operand as struct offset…",
			Self::OpEnum => "Operand as enum…",
			Self::OpStackVar => "Operand as stack variable",
			Self::OpNegate => "Negate operand",
			Self::OpInvert => "Invert operand bits",
			// Decompiler
			Self::Decompile => "Decompile function",
			Self::ToggleHideCasts => "Toggle hide casts",
			Self::MapLvar => "Map local variable…",
			Self::ResetDecompiler => "Reset decompiler",
			Self::CopyPseudoComments => "Copy pseudocode comments to disassembly",
			// Patching & Analysis
			Self::PatchBytes => "Patch bytes…",
			Self::Assemble => "Assemble instruction…",
			Self::RevertPatch => "Revert patched bytes",
			Self::PatchedBytes => "Show patched bytes",
			Self::RebaseProgram => "Rebase program…",
			Self::Reanalyze => "Reanalyze program",
			Self::LoadHeader => "Load C header file…",
			Self::ExportFile => "Export file…",
			Self::RunScript => "Run script…",
			Self::Save => "Save database",
			Self::Undo => "Undo disassembler action",
			Self::Redo => "Redo disassembler action",
			// View & Layout
			Self::ToggleGraph => "Toggle graph view",
			Self::ToggleSplit => "Toggle split pane",
			Self::ToggleSplitDirection => "Toggle split direction",
			Self::SwapPanes => "Swap split panes",
			Self::ToggleSidebar => "Toggle navigator sidebar",
			Self::ToggleInspector => "Toggle inspector sheet",
			Self::ToggleRepl => "Toggle Python REPL",
			Self::ShowLinear => "Show linear disassembly",
			Self::ShowGraph => "Show control-flow graph",
			Self::ShowPseudo => "Show pseudocode",
			Self::ShowHex => "Show hex dump",
			Self::OpenNames => "Open names",
			Self::OpenStrings => "Open strings",
			Self::OpenTypes => "Open local types",
			Self::OpenSegments => "Open segments",
			Self::OpenProblems => "Open problems",
		})
	}

	/// Whether the action is destructive and styled as dangerous in the palette.
	pub const fn is_danger(self) -> bool {
		matches!(
			self,
			Self::Undefine | Self::DeleteFunction | Self::RevertPatch | Self::RebaseProgram
		)
	}
}

#[cfg(test)]
mod tests {
	use super::{Chord, DEFAULTS};

	#[test]
	fn chord_names_round_trip_and_are_unique() {
		let all = Chord::all();
		for chord in &all {
			assert_eq!(Chord::from_id(chord.id()), Some(*chord), "{}", chord.id());
			assert!(!chord.label().is_empty(), "empty label for {}", chord.id());
		}
		let mut ids: Vec<&str> = all.iter().map(|c| c.id()).collect();
		ids.sort_unstable();
		ids.dedup();
		assert_eq!(ids.len(), all.len(), "two chords share a name");
		let mut keys: Vec<&str> = DEFAULTS.iter().map(|&(keys, _)| keys).collect();
		keys.sort_unstable();
		keys.dedup();
		assert_eq!(keys.len(), DEFAULTS.len(), "two chords share default keys");
	}
}
