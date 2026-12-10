//! IDA Pro + Tern keyboard map for `DisasmBlock`.
//!
//! Delegates first to any open floating modal (`modals::handle_key`), respects
//! focused `<input>` / `<textarea>` elements, and binds standard reverse-
//! engineering muscle memory (`Space`, `Tab`/`F5`, `G`, `X`/`Ctrl+X`, `N`, `Y`,
//! `;`/`:`, `C`/`D`/`A`/`U`/`P`, `H`/`R`/`O`, `M`, `[`/`]`, `⌘J`, `⌘S`,
//! `⌘Z`/`⇧⌘Z`, `⌘F`/`Alt+B`/`Alt+I`, `0`/`1`, arrows, `Enter`,
//! `Esc`/`⌘[`/`⌘]`).

use stencil_disasm::{DisasmOp, OperandRepr, SearchKind};
use stencil_ui::{Key, KeyPress};

use super::{ActiveModal, PendingKind, graph, linear, modals};
use crate::{
	session::{
		Pane,
		disasm::{PrimaryMode, SplitCompanion},
	},
	view::Tern,
};

/// Handles a key press inside disassembler block `id`.
///
/// Returns `true` when the key press was handled.
pub fn handle_key(app: &mut Tern, id: u64, press: &KeyPress) -> bool {
	// 1. Active floating modal takes priority.
	if modals::handle_key(app, id, press) {
		return true;
	}
	if app
		.stage
		.disasm(id)
		.is_some_and(|v| !matches!(v.modal, ActiveModal::None))
	{
		return false;
	}

	let mods = press.mods;
	let key = press.latin_key().lowercase();
	let in_field = input_focused(app);

	// 2. Command/Primary shortcuts that work even from non-modal inputs.
	if mods.primary && !mods.alt && !mods.secondary {
		match key {
			Key::Char('s') if !mods.shift => {
				super::save_db(app, id);
				return true;
			},
			Key::Char('j') if !mods.shift => {
				super::toggle_drawer(app, id, None);
				return true;
			},
			Key::Char('f') if !mods.shift => {
				open_search(app, id, SearchKind::Text);
				return true;
			},
			Key::Char('[') if !mods.shift => {
				return super::nav_back(app, id);
			},
			Key::Char(']') if !mods.shift => {
				return super::nav_forward(app, id);
			},
			Key::Char('z') if !in_field => {
				if mods.shift {
					super::redo(app, id);
				} else {
					super::undo(app, id);
				}
				return true;
			},
			_ => {},
		}
	}

	// Never hijack single-letter or navigation keys while typing in an
	// input/textarea.
	if in_field {
		return false;
	}

	// 3. Alt/Option search shortcuts (handle macOS Option-composed characters
	//    via physical key).
	if mods.alt && !mods.primary && !mods.secondary && !mods.shift {
		let us = press.physical.us();
		if key == Key::Char('b') || us == Some('b') {
			open_search(app, id, SearchKind::Bytes);
			return true;
		}
		if key == Key::Char('i') || us == Some('i') {
			open_search(app, id, SearchKind::Immediate);
			return true;
		}
	}

	// 4. Ctrl+X -> Xrefs From.
	if mods.secondary && !mods.primary && !mods.alt && !mods.shift && key == Key::Char('x') {
		let ea = current_ea(app, id);
		super::open_xrefs_modal(app, id, ea, true);
		return true;
	}

	// Only bare (or Shift for `:`) shortcuts below.
	if mods.primary || mods.secondary || mods.alt {
		return false;
	}

	let mode = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.map_or(PrimaryMode::Linear, |b| b.mode);
	let ea = current_ea(app, id);

	// `:` (or shifted `;`) -> Regular comment; unshifted `;` -> Repeatable
	// comment.
	if key == Key::Char(':') || (key == Key::Char(';') && mods.shift) {
		open_comment(app, id, ea, false);
		return true;
	}
	if key == Key::Char(';') {
		open_comment(app, id, ea, true);
		return true;
	}

	if mods.shift {
		return false;
	}

	match key {
		Key::Space => {
			super::toggle_graph_mode(app, id);
			true
		},
		Key::Tab | Key::F(5) => {
			toggle_pseudocode_split(app, id);
			true
		},
		Key::Escape => super::nav_back(app, id),
		Key::Char('g') => {
			super::open_modal(app, id, ActiveModal::Jump { query: String::new(), selected: 0 });
			true
		},
		Key::Char('x') => {
			super::open_xrefs_modal(app, id, ea, false);
			true
		},
		Key::Char('n') => {
			open_rename(app, id, ea);
			true
		},
		Key::Char('y') => {
			open_set_type(app, id, ea);
			true
		},
		Key::Char('c') => {
			super::submit_op(app, id, DisasmOp::MakeCode { ea }, PendingKind::Mutation);
			true
		},
		Key::Char('d') => {
			super::submit_op(app, id, DisasmOp::MakeData { ea, size: 4 }, PendingKind::Mutation);
			true
		},
		Key::Char('a') => {
			super::submit_op(app, id, DisasmOp::MakeString { ea }, PendingKind::Mutation);
			true
		},
		Key::Char('u') => {
			super::submit_op(app, id, DisasmOp::Undefine { ea }, PendingKind::Mutation);
			true
		},
		Key::Char('p') => {
			super::submit_op(app, id, DisasmOp::MakeFunction { ea }, PendingKind::Mutation);
			true
		},
		Key::Char('h') => {
			super::submit_op(
				app,
				id,
				DisasmOp::SetOperandRepr { ea, op_index: 0, repr: OperandRepr::Hex },
				PendingKind::Mutation,
			);
			true
		},
		Key::Char('r') => {
			super::submit_op(
				app,
				id,
				DisasmOp::SetOperandRepr { ea, op_index: 0, repr: OperandRepr::Char },
				PendingKind::Mutation,
			);
			true
		},
		Key::Char('o') => {
			super::submit_op(
				app,
				id,
				DisasmOp::SetOperandRepr { ea, op_index: 0, repr: OperandRepr::Offset },
				PendingKind::Mutation,
			);
			true
		},
		Key::Char('m') => {
			super::toggle_bookmark(app, id, ea);
			true
		},
		Key::Char('[') => {
			super::toggle_sidebar(app, id);
			true
		},
		Key::Char(']') => {
			super::toggle_inspector(app, id);
			true
		},
		Key::Char('0') if mode == PrimaryMode::Graph => {
			if let Some(view) = app.stage.disasm_mut(id) {
				graph::fit_graph(view);
			}
			app.render();
			true
		},
		Key::Char('1') if mode == PrimaryMode::Graph => {
			if let Some(view) = app.stage.disasm_mut(id) {
				graph::zoom_100(view);
			}
			app.render();
			true
		},
		Key::Up if mode == PrimaryMode::Linear => {
			linear::step_row(app, id, -1);
			true
		},
		Key::Down if mode == PrimaryMode::Linear => {
			linear::step_row(app, id, 1);
			true
		},
		Key::PageUp if mode == PrimaryMode::Linear => {
			let step = linear_page_step(app, id);
			linear::step_row(app, id, -step);
			true
		},
		Key::PageDown if mode == PrimaryMode::Linear => {
			let step = linear_page_step(app, id);
			linear::step_row(app, id, step);
			true
		},
		Key::Enter if mode == PrimaryMode::Linear => follow_selected_linear_target(app, id),
		_ => false,
	}
}

/// Whether keyboard focus is currently inside a text input or editable field.
fn input_focused(app: &Tern) -> bool {
	app.ui.focused().is_some_and(|f| {
		app.ui
			.closest(f, "input,textarea,[contenteditable]")
			.is_some()
	})
}

/// Returns the current cursor EA for block `id`.
fn current_ea(app: &Tern, id: u64) -> u64 {
	app.stage.disasm(id).map_or(0, |v| v.cursor_ea)
}

/// Toggles or focuses the synchronized Pseudocode split (`Tab` / `F5`).
fn toggle_pseudocode_split(app: &mut Tern, id: u64) {
	let already_pseudo_split = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.is_some_and(|b| b.split_open && b.split_companion == SplitCompanion::Pseudo);
	if already_pseudo_split {
		super::toggle_split(app, id);
	} else {
		super::set_split_companion(app, id, SplitCompanion::Pseudo);
	}
}

/// Opens the Search modal initialized to `kind`.
fn open_search(app: &mut Tern, id: u64, kind: SearchKind) {
	super::open_modal(app, id, ActiveModal::Search {
		kind,
		query: String::new(),
		hits: Vec::new(),
		selected: 0,
		searching: false,
	});
}

/// Opens the Rename modal pre-populated with the symbol at `ea`.
fn open_rename(app: &mut Tern, id: u64, ea: u64) {
	let (target, old_name) = app.stage.disasm(id).map_or_else(
		|| (format!("0x{ea:x}"), String::new()),
		|v| {
			let existing = v
				.inspector
				.ea_info
				.as_ref()
				.filter(|i| i.ea == ea)
				.and_then(|i| i.name.clone())
				.or_else(|| {
					v.sidebar
						.functions
						.iter()
						.find(|f| f.ea == ea)
						.map(|f| f.name.clone())
				})
				.unwrap_or_default();
			(v.fmt_ea(ea), existing)
		},
	);
	super::open_modal(app, id, ActiveModal::Rename {
		target,
		lvar_func: None,
		old_name: old_name.clone(),
		value: old_name,
	});
}

/// Opens the Set Type modal pre-populated with the existing C type at `ea`.
fn open_set_type(app: &mut Tern, id: u64, ea: u64) {
	let (target, value) = app.stage.disasm(id).map_or_else(
		|| (format!("0x{ea:x}"), String::new()),
		|v| {
			let cur_ty = v
				.inspector
				.ea_info
				.as_ref()
				.filter(|i| i.ea == ea)
				.and_then(|i| i.ty.clone())
				.unwrap_or_default();
			(v.fmt_ea(ea), cur_ty)
		},
	);
	super::open_modal(app, id, ActiveModal::SetType { target, is_local_type: false, value });
}

/// Opens the Comment modal for `ea` (`repeatable` = `;`, regular = `:`).
fn open_comment(app: &mut Tern, id: u64, ea: u64, repeatable: bool) {
	let value = app
		.stage
		.disasm(id)
		.and_then(|v| v.inspector.ea_info.as_ref().filter(|i| i.ea == ea))
		.and_then(|i| {
			if repeatable {
				i.rpt_comment.clone()
			} else {
				i.comment.clone()
			}
		})
		.unwrap_or_default();
	let kind = Some(if repeatable {
		String::from("repeatable")
	} else {
		String::from("regular")
	});
	super::open_modal(app, id, ActiveModal::Comment { ea, repeatable, kind, value });
}

/// Computes the row jump distance for `PageUp` / `PageDown` in Linear mode.
fn linear_page_step(app: &Tern, id: u64) -> i64 {
	let Some(view) = app.stage.disasm(id) else {
		return 24;
	};
	let row_h = view.linear.row_height.max(12.0);
	let visible = (view.linear.viewport_h / row_h).floor();
	#[expect(clippy::cast_possible_truncation, reason = "visible viewport rows fit in i64")]
	let step = (visible as i64 - 2).max(12);
	step
}

/// Follows the selected linear row's branch or operand target address
/// (`Enter`).
fn follow_selected_linear_target(app: &mut Tern, id: u64) -> bool {
	let target = app.stage.disasm(id).and_then(|v| {
		let line = v.linear.row(v.linear.selected_row)?;
		line
			.branch_to
			.or_else(|| line.tokens.iter().find_map(|t| t.target))
	});
	let Some(dst) = target else {
		return false;
	};
	super::jump_to(app, id, dst);
	true
}
