//! Notebook block chords: the `notebook.ID` keymap actions, which run in the
//! focused notebook block (`crate::view::notebook`) and list in the palette
//! while one has focus.
//!
//! The keys are Jupyter's. A chord applies in the mode its keys belong to
//! ([`Chord::mode`]): command mode (a cell selected, no editor focused),
//! edit mode (a cell's editor focused) or both; outside a notebook block,
//! and in the other mode, its keys reach whatever has focus, so the
//! single-letter command keys never reach a terminal.
//!
//! Jupyter's double presses (D,D delete, I,I interrupt, 0,0 restart) are the
//! [`Twice`] chords: the first press arms them in the view and a second
//! within half a second runs them. They are not keymap sequences (`d>d`):
//! a sequence's first chord waits for the next key everywhere, so a plain
//! `d` typed into a terminal would stall.
//!
//! | keys | mode | action |
//! |---|---|---|
//! | ⏎ / Esc | command / edit | edit the selected cell / back to command mode (Esc is the editor's: it closes its find bar first) |
//! | ⇧⏎ | both | run, select below (a new cell at the end) |
//! | ⌃⏎, ⌘⏎ | both | run in place |
//! | ⌥⏎ | both | run, insert a cell below |
//! | A / B | command | insert a cell above / below |
//! | X C V ⇧V | command | cut, copy, paste below, paste above |
//! | D,D | command | delete the selected cells |
//! | Z / ⇧Z, ⌘Z / ⇧⌘Z | command | undo / redo cell operations |
//! | Y M R | command | code, markdown, raw |
//! | 1–6 | command | markdown heading 1–6 |
//! | K ↑ / J ↓ | command | select the cell above / below |
//! | ⇧K ⇧↑ / ⇧J ⇧↓ | command | extend the selection up / down |
//! | ⌃⇧↑ / ⌃⇧↓ | command | move the selected cells up / down |
//! | ⇧M | command | merge the selected cells (one: with the cell below) |
//! | ⌃⇧− (PCs: Ctrl+Alt+−) | edit | split the cell at the caret |
//! | I,I / 0,0 | command | interrupt / restart the kernel |
//! | L / ⇧L | command | line numbers in the cell / in every cell |
//! | O / ⇧O | command | collapse the output / scroll it |
//! | S / ⌘S | command / both | save (with a checkpoint) |
//! | Space / ⇧Space | command | scroll down / up |
//! | ⌘A | command | select every cell |
//! | H | command | the keyboard shortcuts |
//! | ⌘= ⌘− ⌘0 | both | notebook text larger, smaller, reset |
//! | ⇥ | edit | complete from the kernel (with text before the caret; else the editor indents) |
//! | ⇧⇥ | edit | the inspection tooltip (again: expanded; with a selection the editor outdents) |
//! | ⌘F / ⌥⌘F | both | find in the notebook / with replace (Tern's Find command opens it) |
//! | ⌘⏎ | the Properties sheet's metadata editors | apply the JSON |

use crate::session::notebook::Sheet;

/// Where a chord's keys apply in the focused notebook block.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
	/// Command mode: cells selected, no editor focused.
	Command,
	/// Edit mode: a cell's editor focused.
	Edit,
	/// Either mode.
	Any,
}

/// A Jupyter double press: the first press arms it, a second within half a
/// second runs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Twice {
	/// D,D: delete the selected cells.
	Delete,
	/// I,I: interrupt the kernel.
	Interrupt,
	/// 0,0: restart the kernel.
	Restart,
}

impl Twice {
	/// Every double press.
	pub const ALL: [Self; 3] = [Self::Delete, Self::Interrupt, Self::Restart];

	/// The chord a double press runs.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub const fn chord(self) -> Chord {
		match self {
			Self::Delete => Chord::Delete,
			Self::Interrupt => Chord::Interrupt,
			Self::Restart => Chord::Restart,
		}
	}
}

/// A notebook block action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Chord {
	/// Edit the selected cell (edit mode).
	Edit,
	/// Leave the editor (command mode).
	Command,
	/// Run the selected cells and select the one below (inserting a cell
	/// at the end).
	RunSelectBelow,
	/// Run the selected cells in place.
	Run,
	/// Run the selected cells and insert a code cell below.
	RunInsertBelow,
	/// Run every cell.
	RunAll,
	/// Run the cells above the selected one.
	RunAbove,
	/// Run the selected cell and every one below it.
	RunBelow,
	/// Insert a code cell above.
	InsertAbove,
	/// Insert a code cell below.
	InsertBelow,
	/// Cut the selected cells.
	Cut,
	/// Copy the selected cells.
	Copy,
	/// Paste cells below the selection.
	PasteBelow,
	/// Paste cells above the selection.
	PasteAbove,
	/// Duplicate the selected cells below them.
	Duplicate,
	/// Delete the selected cells.
	Delete,
	/// A double press's key ([`Twice`]).
	Twice(Twice),
	/// Undo the last cell operation.
	Undo,
	/// Redo the last undone cell operation.
	Redo,
	/// Turn the selected cells into code.
	ToCode,
	/// Turn the selected cells into markdown.
	ToMarkdown,
	/// Turn the selected cells into raw cells.
	ToRaw,
	/// Turn the selected cells into a markdown heading of this level
	/// (1–6).
	Heading(u8),
	/// Select the cell above.
	SelectAbove,
	/// Select the cell below.
	SelectBelow,
	/// Extend the selection up.
	ExtendAbove,
	/// Extend the selection down.
	ExtendBelow,
	/// Select every cell.
	SelectAll,
	/// Move the selected cells up.
	MoveUp,
	/// Move the selected cells down.
	MoveDown,
	/// Merge the selected cells (one selected: with the cell below).
	Merge,
	/// Merge the selected cell into the one above.
	MergeAbove,
	/// Merge the cell below into the selected one.
	MergeBelow,
	/// Split the edited cell at the caret.
	Split,
	/// Collapse or expand the selected cells' inputs.
	CollapseInput,
	/// Collapse or expand the selected cells' outputs.
	CollapseOutput,
	/// Scroll the selected cells' outputs, or let them grow.
	ScrollOutput,
	/// Line numbers in the selected cells, on or off.
	LineNumbers,
	/// Line numbers in every cell, on or off.
	AllLineNumbers,
	/// Clear the selected cells' outputs.
	ClearOutput,
	/// Clear every cell's outputs.
	ClearAll,
	/// Interrupt the kernel.
	Interrupt,
	/// Restart the kernel (asks first unless the setting is off).
	Restart,
	/// Restart the kernel and clear every output.
	RestartClear,
	/// Restart the kernel and run every cell.
	RestartRunAll,
	/// Shut the kernel down.
	Shutdown,
	/// Choose the interpreter the kernel runs.
	Interpreter,
	/// Save the notebook (and its checkpoint).
	Save,
	/// Save from command mode's plain key (S), which edit mode types.
	SaveKey,
	/// Save the notebook to another file and go on there.
	SaveAs,
	/// Rename the notebook's file.
	Rename,
	/// Go back to the last checkpoint.
	RevertCheckpoint,
	/// Read the notebook from disk again.
	Reload,
	/// Export as a Python script.
	ExportPython,
	/// Export as Markdown (images beside it).
	ExportMarkdown,
	/// Export as a static HTML page.
	ExportHtml,
	/// Scroll the notebook down a page.
	ScrollDown,
	/// Scroll the notebook up a page.
	ScrollUp,
	/// Larger notebook text.
	ZoomIn,
	/// Smaller notebook text.
	ZoomOut,
	/// The notebook text at the terminal's size.
	ZoomReset,
	/// Show or hide a right sheet.
	Sheet(Sheet),
	/// The keyboard shortcuts (Preferences › Keyboard on the notebook
	/// chords).
	Shortcuts,
	/// Find and replace across the notebook's cells.
	FindReplace,
	/// Apply the metadata JSON being edited in the Properties sheet.
	ApplyMetadata,
	/// Complete at the caret from the kernel (with something before the
	/// caret on its line; else ⇥ indents).
	Complete,
	/// The inspection tooltip at the caret (a second press expands it).
	Inspect,
}

/// Every default binding: keys as [`super::DEFAULTS`] spells them (`pc:`
/// and `apple:` rows too) with their chord.
const DEFAULTS: &[(&str, Chord)] = &[
	("enter", Chord::Edit),
	("shift+enter", Chord::RunSelectBelow),
	("ctrl+enter", Chord::Run),
	("apple:cmd+enter", Chord::Run),
	("alt+enter", Chord::RunInsertBelow),
	("a", Chord::InsertAbove),
	("b", Chord::InsertBelow),
	("x", Chord::Cut),
	("c", Chord::Copy),
	("v", Chord::PasteBelow),
	("shift+v", Chord::PasteAbove),
	("d", Chord::Twice(Twice::Delete)),
	("z", Chord::Undo),
	("cmd+z", Chord::Undo),
	("shift+z", Chord::Redo),
	("apple:shift+cmd+z", Chord::Redo),
	("y", Chord::ToCode),
	("m", Chord::ToMarkdown),
	("r", Chord::ToRaw),
	("1", Chord::Heading(1)),
	("2", Chord::Heading(2)),
	("3", Chord::Heading(3)),
	("4", Chord::Heading(4)),
	("5", Chord::Heading(5)),
	("6", Chord::Heading(6)),
	("k", Chord::SelectAbove),
	("up", Chord::SelectAbove),
	("j", Chord::SelectBelow),
	("down", Chord::SelectBelow),
	("shift+k", Chord::ExtendAbove),
	("shift+up", Chord::ExtendAbove),
	("shift+j", Chord::ExtendBelow),
	("shift+down", Chord::ExtendBelow),
	("ctrl+shift+up", Chord::MoveUp),
	("ctrl+shift+down", Chord::MoveDown),
	("shift+m", Chord::Merge),
	// Ctrl+Shift+− shrinks the font on PCs, ahead of this.
	("apple:ctrl+shift+minus", Chord::Split),
	("pc:ctrl+alt+minus", Chord::Split),
	("i", Chord::Twice(Twice::Interrupt)),
	("0", Chord::Twice(Twice::Restart)),
	("l", Chord::LineNumbers),
	("shift+l", Chord::AllLineNumbers),
	("o", Chord::CollapseOutput),
	("shift+o", Chord::ScrollOutput),
	("s", Chord::SaveKey),
	("cmd+s", Chord::Save),
	("space", Chord::ScrollDown),
	("shift+space", Chord::ScrollUp),
	("cmd+a", Chord::SelectAll),
	("h", Chord::Shortcuts),
	("apple:cmd+=", Chord::ZoomIn),
	("apple:shift+cmd+=", Chord::ZoomIn),
	("pc:ctrl+shift+equal", Chord::ZoomIn),
	("cmd+-", Chord::ZoomOut),
	("apple:cmd+0", Chord::ZoomReset),
	("pc:ctrl+shift+backspace", Chord::ZoomReset),
	("alt+cmd+f", Chord::FindReplace),
	("apple:cmd+enter", Chord::ApplyMetadata),
	("pc:ctrl+enter", Chord::ApplyMetadata),
	("tab", Chord::Complete),
	("shift+tab", Chord::Inspect),
];

/// Every default binding: keys as [`super::DEFAULTS`] spells them (`pc:`
/// and `apple:` rows too) with their chord.
pub fn defaults() -> impl Iterator<Item = (&'static str, Chord)> {
	DEFAULTS.iter().copied()
}

impl Chord {
	/// Every chord, in palette order.
	pub fn all() -> Vec<Self> {
		let mut all = vec![
			Self::Edit,
			Self::Command,
			Self::RunSelectBelow,
			Self::Run,
			Self::RunInsertBelow,
			Self::RunAll,
			Self::RunAbove,
			Self::RunBelow,
			Self::InsertAbove,
			Self::InsertBelow,
			Self::Cut,
			Self::Copy,
			Self::PasteBelow,
			Self::PasteAbove,
			Self::Duplicate,
			Self::Delete,
		];
		all.extend(Twice::ALL.map(Self::Twice));
		all.extend([Self::Undo, Self::Redo, Self::ToCode, Self::ToMarkdown, Self::ToRaw]);
		all.extend((1..=6).map(Self::Heading));
		all.extend([
			Self::SelectAbove,
			Self::SelectBelow,
			Self::ExtendAbove,
			Self::ExtendBelow,
			Self::SelectAll,
			Self::MoveUp,
			Self::MoveDown,
			Self::Merge,
			Self::MergeAbove,
			Self::MergeBelow,
			Self::Split,
			Self::CollapseInput,
			Self::CollapseOutput,
			Self::ScrollOutput,
			Self::LineNumbers,
			Self::AllLineNumbers,
			Self::ClearOutput,
			Self::ClearAll,
			Self::Interrupt,
			Self::Restart,
			Self::RestartClear,
			Self::RestartRunAll,
			Self::Shutdown,
			Self::Interpreter,
			Self::Save,
			Self::SaveKey,
			Self::SaveAs,
			Self::Rename,
			Self::RevertCheckpoint,
			Self::Reload,
			Self::ExportPython,
			Self::ExportMarkdown,
			Self::ExportHtml,
			Self::ScrollDown,
			Self::ScrollUp,
			Self::ZoomIn,
			Self::ZoomOut,
			Self::ZoomReset,
		]);
		all.extend(Sheet::ALL.map(Self::Sheet));
		all.extend([
			Self::Shortcuts,
			Self::FindReplace,
			Self::ApplyMetadata,
			Self::Complete,
			Self::Inspect,
		]);
		all
	}

	/// Its name after `notebook.` (`run`, `heading.2`, `sheet.contents`).
	pub fn id(self) -> String {
		let fixed = match self {
			Self::Edit => "edit",
			Self::Command => "command",
			Self::RunSelectBelow => "run_select_below",
			Self::Run => "run",
			Self::RunInsertBelow => "run_insert_below",
			Self::RunAll => "run_all",
			Self::RunAbove => "run_above",
			Self::RunBelow => "run_below",
			Self::InsertAbove => "insert_above",
			Self::InsertBelow => "insert_below",
			Self::Cut => "cut",
			Self::Copy => "copy",
			Self::PasteBelow => "paste_below",
			Self::PasteAbove => "paste_above",
			Self::Duplicate => "duplicate",
			Self::Delete => "delete",
			Self::Twice(Twice::Delete) => "twice.delete",
			Self::Twice(Twice::Interrupt) => "twice.interrupt",
			Self::Twice(Twice::Restart) => "twice.restart",
			Self::Undo => "undo",
			Self::Redo => "redo",
			Self::ToCode => "to_code",
			Self::ToMarkdown => "to_markdown",
			Self::ToRaw => "to_raw",
			Self::Heading(level) => return format!("heading.{level}"),
			Self::SelectAbove => "select_above",
			Self::SelectBelow => "select_below",
			Self::ExtendAbove => "extend_above",
			Self::ExtendBelow => "extend_below",
			Self::SelectAll => "select_all",
			Self::MoveUp => "move_up",
			Self::MoveDown => "move_down",
			Self::Merge => "merge",
			Self::MergeAbove => "merge_above",
			Self::MergeBelow => "merge_below",
			Self::Split => "split",
			Self::CollapseInput => "collapse_input",
			Self::CollapseOutput => "collapse_output",
			Self::ScrollOutput => "scroll_output",
			Self::LineNumbers => "line_numbers",
			Self::AllLineNumbers => "all_line_numbers",
			Self::ClearOutput => "clear_output",
			Self::ClearAll => "clear_all",
			Self::Interrupt => "interrupt",
			Self::Restart => "restart",
			Self::RestartClear => "restart_clear",
			Self::RestartRunAll => "restart_run_all",
			Self::Shutdown => "shutdown",
			Self::Interpreter => "interpreter",
			Self::Save => "save",
			Self::SaveKey => "save_key",
			Self::SaveAs => "save_as",
			Self::Rename => "rename",
			Self::RevertCheckpoint => "revert_checkpoint",
			Self::Reload => "reload",
			Self::ExportPython => "export_python",
			Self::ExportMarkdown => "export_markdown",
			Self::ExportHtml => "export_html",
			Self::ScrollDown => "scroll_down",
			Self::ScrollUp => "scroll_up",
			Self::ZoomIn => "zoom_in",
			Self::ZoomOut => "zoom_out",
			Self::ZoomReset => "zoom_reset",
			Self::Sheet(sheet) => return format!("sheet.{}", sheet.code()),
			Self::Shortcuts => "shortcuts",
			Self::FindReplace => "find_replace",
			Self::ApplyMetadata => "apply_metadata",
			Self::Complete => "complete",
			Self::Inspect => "inspect",
		};
		String::from(fixed)
	}

	/// The chord [`Chord::id`] names.
	pub fn from_id(id: &str) -> Option<Self> {
		Self::all().into_iter().find(|c| c.id() == id)
	}

	/// What the palette and the Keyboard page call it.
	pub const fn label(self) -> &'static str {
		match self {
			Self::Edit => "Edit cell",
			Self::Command => "Leave cell editor",
			Self::RunSelectBelow => "Run cell, select below",
			Self::Run => "Run selected cells",
			Self::RunInsertBelow => "Run cell, insert below",
			Self::RunAll => "Run all cells",
			Self::RunAbove => "Run cells above",
			Self::RunBelow => "Run selected cell and below",
			Self::InsertAbove => "Insert cell above",
			Self::InsertBelow => "Insert cell below",
			Self::Cut => "Cut cells",
			Self::Copy => "Copy cells",
			Self::PasteBelow => "Paste cells below",
			Self::PasteAbove => "Paste cells above",
			Self::Duplicate => "Duplicate cells",
			Self::Delete => "Delete cells",
			Self::Twice(Twice::Delete) => "Delete cells (press twice)",
			Self::Twice(Twice::Interrupt) => "Interrupt kernel (press twice)",
			Self::Twice(Twice::Restart) => "Restart kernel (press twice)",
			Self::Undo => "Undo cell operation",
			Self::Redo => "Redo cell operation",
			Self::ToCode => "Change to code",
			Self::ToMarkdown => "Change to markdown",
			Self::ToRaw => "Change to raw",
			Self::Heading(1) => "Heading 1",
			Self::Heading(2) => "Heading 2",
			Self::Heading(3) => "Heading 3",
			Self::Heading(4) => "Heading 4",
			Self::Heading(5) => "Heading 5",
			Self::Heading(_) => "Heading 6",
			Self::SelectAbove => "Select cell above",
			Self::SelectBelow => "Select cell below",
			Self::ExtendAbove => "Extend selection above",
			Self::ExtendBelow => "Extend selection below",
			Self::SelectAll => "Select all cells",
			Self::MoveUp => "Move cells up",
			Self::MoveDown => "Move cells down",
			Self::Merge => "Merge selected cells",
			Self::MergeAbove => "Merge cell above",
			Self::MergeBelow => "Merge cell below",
			Self::Split => "Split cell",
			Self::CollapseInput => "Collapse input",
			Self::CollapseOutput => "Collapse output",
			Self::ScrollOutput => "Scroll output",
			Self::LineNumbers => "Line numbers",
			Self::AllLineNumbers => "Line numbers in all cells",
			Self::ClearOutput => "Clear cell output",
			Self::ClearAll => "Clear all outputs",
			Self::Interrupt => "Interrupt kernel",
			Self::Restart => "Restart kernel…",
			Self::RestartClear => "Restart kernel and clear outputs…",
			Self::RestartRunAll => "Restart kernel and run all…",
			Self::Shutdown => "Shut down kernel",
			Self::Interpreter => "Change interpreter…",
			Self::Save => "Save notebook",
			Self::SaveKey => "Save notebook (command mode)",
			Self::SaveAs => "Save notebook as…",
			Self::Rename => "Rename notebook…",
			Self::RevertCheckpoint => "Revert notebook to checkpoint…",
			Self::Reload => "Reload notebook from disk",
			Self::ExportPython => "Export notebook as Python…",
			Self::ExportMarkdown => "Export notebook as Markdown…",
			Self::ExportHtml => "Export notebook as HTML…",
			Self::ScrollDown => "Scroll notebook down",
			Self::ScrollUp => "Scroll notebook up",
			Self::ZoomIn => "Zoom notebook in",
			Self::ZoomOut => "Zoom notebook out",
			Self::ZoomReset => "Reset notebook zoom",
			Self::Sheet(Sheet::Contents) => "Table of contents",
			Self::Sheet(Sheet::Properties) => "Cell properties",
			Self::Sheet(Sheet::Variables) => "Variables",
			Self::Sheet(Sheet::Help) => "Contextual help",
			Self::Shortcuts => "Notebook keyboard shortcuts",
			Self::FindReplace => "Find and replace in notebook",
			Self::ApplyMetadata => "Apply metadata",
			Self::Complete => "Complete",
			Self::Inspect => "Show inspection tooltip",
		}
	}

	/// Where its keys apply ([`Mode`]); the palette and menus run any chord
	/// in either mode.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub const fn mode(self) -> Mode {
		match self {
			Self::Edit
			| Self::InsertAbove
			| Self::InsertBelow
			| Self::Cut
			| Self::Copy
			| Self::PasteBelow
			| Self::PasteAbove
			| Self::Duplicate
			| Self::Delete
			| Self::Twice(_)
			| Self::Undo
			| Self::Redo
			| Self::ToCode
			| Self::ToMarkdown
			| Self::ToRaw
			| Self::Heading(_)
			| Self::SelectAbove
			| Self::SelectBelow
			| Self::ExtendAbove
			| Self::ExtendBelow
			| Self::SelectAll
			| Self::MoveUp
			| Self::MoveDown
			| Self::Merge
			| Self::MergeAbove
			| Self::MergeBelow
			| Self::CollapseInput
			| Self::CollapseOutput
			| Self::ScrollOutput
			| Self::LineNumbers
			| Self::AllLineNumbers
			| Self::ClearOutput
			| Self::ScrollDown
			| Self::ScrollUp
			| Self::SaveKey
			| Self::Shortcuts => Mode::Command,
			Self::Command | Self::Split | Self::Complete | Self::Inspect => Mode::Edit,
			_ => Mode::Any,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::Chord;

	#[test]
	fn chord_names_round_trip_and_are_unique() {
		let all = Chord::all();
		for chord in &all {
			assert_eq!(Chord::from_id(&chord.id()), Some(*chord), "{}", chord.id());
		}
		let mut ids: Vec<String> = all.iter().map(|c| c.id()).collect();
		ids.sort();
		ids.dedup();
		assert_eq!(ids.len(), all.len(), "two chords share a name");
	}
}
