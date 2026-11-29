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
	pub fn label(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Edit => stencil_i18n::tr!("files_carly.keymap_notebook.edit_cell"),
			Self::Command => stencil_i18n::tr!("files_carly.keymap_notebook.leave_cell_editor"),
			Self::RunSelectBelow => {
				stencil_i18n::tr!("files_carly.keymap_notebook.run_cell_select_below")
			},
			Self::Run => stencil_i18n::tr!("files_carly.keymap_notebook.run_selected_cells"),
			Self::RunInsertBelow => {
				stencil_i18n::tr!("files_carly.keymap_notebook.run_cell_insert_below")
			},
			Self::RunAll => stencil_i18n::tr!("files_carly.keymap_notebook.run_all_cells"),
			Self::RunAbove => stencil_i18n::tr!("files_carly.keymap_notebook.run_cells_above"),
			Self::RunBelow => {
				stencil_i18n::tr!("files_carly.keymap_notebook.run_selected_cell_and_below")
			},
			Self::InsertAbove => stencil_i18n::tr!("files_carly.keymap_notebook.insert_cell_above"),
			Self::InsertBelow => stencil_i18n::tr!("files_carly.keymap_notebook.insert_cell_below"),
			Self::Cut => stencil_i18n::tr!("files_carly.keymap_notebook.cut_cells"),
			Self::Copy => stencil_i18n::tr!("files_carly.keymap_notebook.copy_cells"),
			Self::PasteBelow => stencil_i18n::tr!("files_carly.keymap_notebook.paste_cells_below"),
			Self::PasteAbove => stencil_i18n::tr!("files_carly.keymap_notebook.paste_cells_above"),
			Self::Duplicate => stencil_i18n::tr!("files_carly.keymap_notebook.duplicate_cells"),
			Self::Delete => stencil_i18n::tr!("files_carly.keymap_notebook.delete_cells"),
			Self::Twice(Twice::Delete) => {
				stencil_i18n::tr!("files_carly.keymap_notebook.delete_cells_press_twice")
			},
			Self::Twice(Twice::Interrupt) => {
				stencil_i18n::tr!("files_carly.keymap_notebook.interrupt_kernel_press_twice")
			},
			Self::Twice(Twice::Restart) => {
				stencil_i18n::tr!("files_carly.keymap_notebook.restart_kernel_press_twice")
			},
			Self::Undo => stencil_i18n::tr!("files_carly.keymap_notebook.undo_cell_operation"),
			Self::Redo => stencil_i18n::tr!("files_carly.keymap_notebook.redo_cell_operation"),
			Self::ToCode => stencil_i18n::tr!("files_carly.keymap_notebook.change_to_code"),
			Self::ToMarkdown => stencil_i18n::tr!("files_carly.keymap_notebook.change_to_markdown"),
			Self::ToRaw => stencil_i18n::tr!("files_carly.keymap_notebook.change_to_raw"),
			Self::Heading(1) => stencil_i18n::tr!("files_carly.keymap_notebook.heading_1"),
			Self::Heading(2) => stencil_i18n::tr!("files_carly.keymap_notebook.heading_2"),
			Self::Heading(3) => stencil_i18n::tr!("files_carly.keymap_notebook.heading_3"),
			Self::Heading(4) => stencil_i18n::tr!("files_carly.keymap_notebook.heading_4"),
			Self::Heading(5) => stencil_i18n::tr!("files_carly.keymap_notebook.heading_5"),
			Self::Heading(_) => stencil_i18n::tr!("files_carly.keymap_notebook.heading_6"),
			Self::SelectAbove => stencil_i18n::tr!("files_carly.keymap_notebook.select_cell_above"),
			Self::SelectBelow => stencil_i18n::tr!("files_carly.keymap_notebook.select_cell_below"),
			Self::ExtendAbove => {
				stencil_i18n::tr!("files_carly.keymap_notebook.extend_selection_above")
			},
			Self::ExtendBelow => {
				stencil_i18n::tr!("files_carly.keymap_notebook.extend_selection_below")
			},
			Self::SelectAll => stencil_i18n::tr!("files_carly.keymap_notebook.select_all_cells"),
			Self::MoveUp => stencil_i18n::tr!("files_carly.keymap_notebook.move_cells_up"),
			Self::MoveDown => stencil_i18n::tr!("files_carly.keymap_notebook.move_cells_down"),
			Self::Merge => stencil_i18n::tr!("files_carly.keymap_notebook.merge_selected_cells"),
			Self::MergeAbove => stencil_i18n::tr!("files_carly.keymap_notebook.merge_cell_above"),
			Self::MergeBelow => stencil_i18n::tr!("files_carly.keymap_notebook.merge_cell_below"),
			Self::Split => stencil_i18n::tr!("files_carly.keymap_notebook.split_cell"),
			Self::CollapseInput => stencil_i18n::tr!("files_carly.keymap_notebook.collapse_input"),
			Self::CollapseOutput => stencil_i18n::tr!("files_carly.keymap_notebook.collapse_output"),
			Self::ScrollOutput => stencil_i18n::tr!("files_carly.keymap_notebook.scroll_output"),
			Self::LineNumbers => stencil_i18n::tr!("files_carly.keymap_notebook.line_numbers"),
			Self::AllLineNumbers => {
				stencil_i18n::tr!("files_carly.keymap_notebook.line_numbers_in_all_cells")
			},
			Self::ClearOutput => stencil_i18n::tr!("files_carly.keymap_notebook.clear_cell_output"),
			Self::ClearAll => stencil_i18n::tr!("files_carly.keymap_notebook.clear_all_outputs"),
			Self::Interrupt => stencil_i18n::tr!("files_carly.keymap_notebook.interrupt_kernel"),
			Self::Restart => stencil_i18n::tr!("files_carly.keymap_notebook.restart_kernel"),
			Self::RestartClear => {
				stencil_i18n::tr!("files_carly.keymap_notebook.restart_kernel_and_clear_outputs")
			},
			Self::RestartRunAll => {
				stencil_i18n::tr!("files_carly.keymap_notebook.restart_kernel_and_run_all")
			},
			Self::Shutdown => stencil_i18n::tr!("files_carly.keymap_notebook.shut_down_kernel"),
			Self::Interpreter => stencil_i18n::tr!("files_carly.keymap_notebook.change_interpreter"),
			Self::Save => stencil_i18n::tr!("files_carly.keymap_notebook.save_notebook"),
			Self::SaveKey => {
				stencil_i18n::tr!("files_carly.keymap_notebook.save_notebook_command_mode")
			},
			Self::SaveAs => stencil_i18n::tr!("files_carly.keymap_notebook.save_notebook_as"),
			Self::Rename => stencil_i18n::tr!("files_carly.keymap_notebook.rename_notebook"),
			Self::RevertCheckpoint => {
				stencil_i18n::tr!("files_carly.keymap_notebook.revert_notebook_to_checkpoint")
			},
			Self::Reload => stencil_i18n::tr!("files_carly.keymap_notebook.reload_notebook_from_disk"),
			Self::ExportPython => {
				stencil_i18n::tr!("files_carly.keymap_notebook.export_notebook_as_python")
			},
			Self::ExportMarkdown => {
				stencil_i18n::tr!("files_carly.keymap_notebook.export_notebook_as_markdown")
			},
			Self::ExportHtml => {
				stencil_i18n::tr!("files_carly.keymap_notebook.export_notebook_as_html")
			},
			Self::ScrollDown => stencil_i18n::tr!("files_carly.keymap_notebook.scroll_notebook_down"),
			Self::ScrollUp => stencil_i18n::tr!("files_carly.keymap_notebook.scroll_notebook_up"),
			Self::ZoomIn => stencil_i18n::tr!("files_carly.keymap_notebook.zoom_notebook_in"),
			Self::ZoomOut => stencil_i18n::tr!("files_carly.keymap_notebook.zoom_notebook_out"),
			Self::ZoomReset => stencil_i18n::tr!("files_carly.keymap_notebook.reset_notebook_zoom"),
			Self::Sheet(Sheet::Contents) => {
				stencil_i18n::tr!("files_carly.keymap_notebook.table_of_contents")
			},
			Self::Sheet(Sheet::Properties) => {
				stencil_i18n::tr!("files_carly.keymap_notebook.cell_properties")
			},
			Self::Sheet(Sheet::Variables) => {
				stencil_i18n::tr!("files_carly.keymap_notebook.variables")
			},
			Self::Sheet(Sheet::Help) => {
				stencil_i18n::tr!("files_carly.keymap_notebook.contextual_help")
			},
			Self::Shortcuts => {
				stencil_i18n::tr!("files_carly.keymap_notebook.notebook_keyboard_shortcuts")
			},
			Self::FindReplace => {
				stencil_i18n::tr!("files_carly.keymap_notebook.find_and_replace_in_notebook")
			},
			Self::ApplyMetadata => stencil_i18n::tr!("files_carly.keymap_notebook.apply_metadata"),
			Self::Complete => stencil_i18n::tr!("files_carly.keymap_notebook.complete"),
			Self::Inspect => stencil_i18n::tr!("files_carly.keymap_notebook.show_inspection_tooltip"),
		}
	}

	/// Where its keys apply ([`Mode`]); the palette and menus run any chord
	/// in either mode.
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
