//! Floating Geist Glass modals for `DisasmBlock`.
//!
//! Covers Jump Anywhere (`G`), Cross-References (`X` / `Ctrl+X`), Rename (`N`),
//! Set C Type / Local Type (`Y`), Comment (`;` / `:` / `I` / `Shift+I` / `/`),
//! Binary Search (`⌘F` / `Alt+B` / `Alt+I`), Patch Bytes, Expression Calculator
//! (`?`), Structure Offset (`T`), Declare Struct (`Alt+Q`), Enum Constant
//! (`M`), Edit Function (`Alt+P`), Edit Segment, Rebase Program, Assemble
//! Instruction, Make Array (`*`), Map Local Variable (`=`), Manual Operand
//! (`Alt+F1`), Export / Produce File (`Shift+E`), Load C Header (`Ctrl+F9`),
//! Run Script (`Alt+F7`), Bookmarks (`Alt+M` / `Ctrl+M`), Local Variable Type &
//! Comment, Stack Variable Rename & Type, Rename Register (`V`), Change SP
//! Delta (`Alt+K`), and Force Call Type.

use stencil_disasm::{
	DataKind, DisasmOp, EvalExprResult, ExportKind, LocalVarInfo, OperandRepr, SearchHit,
	SearchKind, StaticSnapshot, TypeKind, TypeSummary, XrefEntry, static_eval_expr,
};
use stencil_hash::HashSet;
use stencil_kit::ToastLevel;
use stencil_ui::{AttrValue, Event, EventKind, Key, KeyPress, NodeId, Ui, ui};

use super::{ActiveModal, BackendPhase, DisasmView, PendingKind};
use crate::{
	session::{
		Pane,
		disasm::{Bookmark, DisasmBlock},
	},
	view::Tern,
};

/// Maximum number of candidate rows shown in Jump Anywhere.
const MAX_JUMP_RESULTS: usize = 60;
/// Maximum search hits requested from the backend worker.
const MAX_SEARCH_HITS: u32 = 200;

/// One candidate destination shown in the `G` Jump Anywhere modal.
#[derive(Clone, Debug)]
struct JumpItem {
	ea:     u64,
	kind:   &'static str,
	label:  String,
	detail: String,
	score:  u32,
}

/// All export formats shown in the Export / Produce File modal.
const EXPORT_KINDS: [(ExportKind, &str, &str); 6] = [
	(ExportKind::Asm, "asm", "ASM"),
	(ExportKind::Lst, "lst", "LST"),
	(ExportKind::C, "c", "Decompiled C"),
	(ExportKind::Header, "header", "C Header"),
	(ExportKind::Map, "map", "MAP"),
	(ExportKind::PatchedExe, "patched_exe", "Patched Exe"),
];

/// Synchronizes `view.modal_host` against `view.modal` without dropping input
/// focus when updating results or toggle state inside an already-open modal.
pub fn sync(ui: &mut Ui<Tern>, view: &mut DisasmView, block: &DisasmBlock) {
	if matches!(view.modal, ActiveModal::None) {
		if !ui.children(view.modal_host).is_empty() {
			ui.clear_children(view.modal_host);
		}
		view.modal_rendered = view.modal_rev;
		return;
	}

	let key = modal_key(&view.modal);
	let existing_card = first_modal_card(ui, view.modal_host);
	let same_modal = existing_card.is_some_and(|c| attr_eq(ui, c, "data-modal", &key));

	// Async lists that arrive from background worker replies outside
	// `modal_rev`.
	let xref_rev = view.inspector.rev.to_string();
	let xrefs_stale = matches!(view.modal, ActiveModal::Xrefs { .. })
		&& existing_card
			.and_then(|c| find_slot(ui, c, "list"))
			.is_none_or(|n| !attr_eq(ui, n, "data-xref-rev", &xref_rev));

	let side_rev = view.sidebar.rev.to_string();
	let types_stale = matches!(
		view.modal,
		ActiveModal::StructOffset { .. }
			| ActiveModal::DeclareStruct { .. }
			| ActiveModal::EnumPicker { .. }
			| ActiveModal::JumpBookmark { .. }
	) && existing_card
		.and_then(|c| find_slot(ui, c, "list"))
		.is_none_or(|n| !attr_eq(ui, n, "data-side-rev", &side_rev));

	let pseudo_rev = view.pseudo.rev.to_string();
	let lvars_stale = matches!(view.modal, ActiveModal::MapLvar { .. })
		&& existing_card
			.and_then(|c| find_slot(ui, c, "list"))
			.is_none_or(|n| !attr_eq(ui, n, "data-pseudo-rev", &pseudo_rev));

	if same_modal
		&& view.modal_rendered == view.modal_rev
		&& !xrefs_stale
		&& !types_stale
		&& !lvars_stale
	{
		return;
	}

	view.modal_rendered = view.modal_rev;
	let id = view.id;

	if !same_modal {
		ui.clear_children(view.modal_host);
		mount_modal(ui, view, block, id, &key);
	} else if let Some(card) = existing_card {
		patch_modal(ui, view, block, id, card);
	}
}

/// Handles keyboard navigation and submission for the active modal.
///
/// Returns `true` when the key press was consumed by the modal.
pub fn handle_key(app: &mut Tern, id: u64, press: &KeyPress) -> bool {
	let modal = match app.stage.disasm(id) {
		Some(v) if !matches!(v.modal, ActiveModal::None) => v.modal.clone(),
		_ => return false,
	};

	match press.key {
		Key::Escape => {
			super::close_modal(app, id);
			true
		},
		Key::Up => move_selection(app, id, -1),
		Key::Down => move_selection(app, id, 1),
		Key::Tab => {
			if let ActiveModal::Xrefs { .. } = modal {
				toggle_xref_dir(app, id);
				true
			} else {
				false
			}
		},
		Key::Enter => match modal {
			ActiveModal::SetType { is_local_type: true, .. } => {
				if press.mods.primary {
					submit_active(app, id);
					true
				} else {
					false
				}
			},
			ActiveModal::SetType { is_local_type: false, .. } => {
				if !press.mods.shift || press.mods.primary {
					submit_active(app, id);
					true
				} else {
					false
				}
			},
			ActiveModal::Calculator { expr } => {
				if press.mods.primary {
					jump_calculator_result(app, id);
				} else {
					run_calculator_eval(app, id, expr);
				}
				true
			},
			_ => {
				submit_active(app, id);
				true
			},
		},
		_ => false,
	}
}

/// Stable identity key for keeping an open modal's `<input>` mounted across
/// updates.
fn modal_key(modal: &ActiveModal) -> String {
	match modal {
		ActiveModal::None => String::new(),
		ActiveModal::Jump { .. } => String::from("jump"),
		ActiveModal::Xrefs { ea, .. } => format!("xrefs:{ea:x}"),
		ActiveModal::Rename { target, lvar_func, old_name, .. } => {
			format!("rename:{target}:{old_name}:{lvar_func:?}")
		},
		ActiveModal::SetType { target, is_local_type, .. } => {
			format!("type:{target}:{is_local_type}")
		},
		ActiveModal::Comment { ea, kind, .. } => {
			let slot = match kind.as_deref() {
				Some("anterior") => "anterior",
				Some("posterior") => "posterior",
				Some("pseudo") => "pseudo",
				_ => "inline",
			};
			format!("comment:{ea:x}:{slot}")
		},
		ActiveModal::Search { .. } => String::from("search"),
		ActiveModal::PatchBytes { ea, .. } => format!("patch:{ea:x}"),
		ActiveModal::Calculator { .. } => String::from("calculator"),
		ActiveModal::StructOffset { ea, op_index, .. } => format!("struct_off:{ea:x}:{op_index}"),
		ActiveModal::DeclareStruct { ea, .. } => format!("decl_struct:{ea:x}"),
		ActiveModal::EnumPicker { ea, op_index, .. } => format!("enum_pick:{ea:x}:{op_index}"),
		ActiveModal::EditFunction { ea, .. } => format!("edit_func:{ea:x}"),
		ActiveModal::EditSegment { ea, .. } => format!("edit_seg:{ea:x}"),
		ActiveModal::RebaseProgram { .. } => String::from("rebase"),
		ActiveModal::Assemble { ea, .. } => format!("assemble:{ea:x}"),
		ActiveModal::MakeArray { ea, .. } => format!("make_array:{ea:x}"),
		ActiveModal::MapLvar { func_ea, src_name, .. } => {
			format!("map_lvar:{func_ea:x}:{src_name}")
		},
		ActiveModal::ManualOperand { ea, op_index, .. } => format!("manual_op:{ea:x}:{op_index}"),
		ActiveModal::ExportFile { .. } => String::from("export_file"),
		ActiveModal::LoadHeader { .. } => String::from("load_header"),
		ActiveModal::RunScript { .. } => String::from("run_script"),
		ActiveModal::BookmarkNote { ea, .. } => format!("bmark_note:{ea:x}"),
		ActiveModal::JumpBookmark { .. } => String::from("jump_bmark"),
		ActiveModal::SetLvarType { func_ea, name, .. } => format!("lvar_type:{func_ea:x}:{name}"),
		ActiveModal::SetLvarComment { func_ea, name, .. } => format!("lvar_cmt:{func_ea:x}:{name}"),
		ActiveModal::RenameStackVar { func_ea, offset, .. } => {
			format!("ren_svar:{func_ea:x}:{offset}")
		},
		ActiveModal::SetStackVarType { func_ea, offset, .. } => {
			format!("type_svar:{func_ea:x}:{offset}")
		},
		ActiveModal::RenameRegister { func_ea, .. } => format!("ren_reg:{func_ea:x}"),
		ActiveModal::SetSpDelta { func_ea, ea, .. } => format!("sp_delta:{func_ea:x}:{ea:x}"),
		ActiveModal::ForceCallType { func_ea, call_ea, .. } => {
			format!("force_call:{func_ea:x}:{call_ea:x}")
		},
	}
}

/// Returns the `.da-modal` card node inside `modal_host`, if mounted.
fn first_modal_card(ui: &Ui<Tern>, host: NodeId) -> Option<NodeId> {
	let scrim = ui.children(host).first().copied()?;
	ui.children(scrim).first().copied()
}

/// Compares a node's string attribute `name` against `expected`.
fn attr_eq(ui: &Ui<Tern>, node: NodeId, name: &str, expected: &str) -> bool {
	ui.attr(node, name)
		.and_then(AttrValue::text)
		.is_some_and(|v| v.as_ref() == expected)
}

/// Recursively locates a descendant tagged with `data-slot={slot}`.
fn find_slot(ui: &Ui<Tern>, node: NodeId, slot: &str) -> Option<NodeId> {
	for &child in ui.children(node) {
		if attr_eq(ui, child, "data-slot", slot) {
			return Some(child);
		}
		if !attr_eq(ui, child, "data-slot", "list")
			&& let Some(found) = find_slot(ui, child, slot)
		{
			return Some(found);
		}
	}
	None
}

/// Mounts the backdrop scrim and floating glass card for `view.modal`.
fn mount_modal(ui: &mut Ui<Tern>, view: &DisasmView, block: &DisasmBlock, id: u64, key: &str) {
	let wide = matches!(
		view.modal,
		ActiveModal::Jump { .. }
			| ActiveModal::Xrefs { .. }
			| ActiveModal::Search { .. }
			| ActiveModal::SetType { is_local_type: true, .. }
			| ActiveModal::Calculator { .. }
			| ActiveModal::StructOffset { .. }
			| ActiveModal::DeclareStruct { .. }
			| ActiveModal::EnumPicker { .. }
			| ActiveModal::EditFunction { .. }
			| ActiveModal::ExportFile { .. }
			| ActiveModal::JumpBookmark { .. }
	);
	let shell = ui!(ui, view.modal_host =>
		<div ref=scrim class="da-modal-scrim">
			<div ref=card class="da-modal" class:wide={wide} data-modal={key.to_owned()} role="dialog"/>
		</div>
	);

	let scrim = shell.scrim;
	ui.on(scrim, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		if ev.target == scrim {
			ev.stop();
			super::close_modal(app, id);
		}
	});
	ui.on(shell.card, EventKind::Click, |_, ev: &mut Event| {
		ev.stop();
	});

	match &view.modal {
		ActiveModal::None => {},
		ActiveModal::Jump { query, selected } => {
			mount_jump(ui, shell.card, view, block, id, query, *selected);
		},
		ActiveModal::Xrefs { ea, show_from, filter, selected } => {
			mount_xrefs(ui, shell.card, view, id, *ea, *show_from, filter, *selected);
		},
		ActiveModal::Rename { target, lvar_func, old_name, value } => {
			mount_rename(ui, shell.card, id, target, *lvar_func, old_name, value);
		},
		ActiveModal::SetType { target, is_local_type, value } => {
			mount_set_type(ui, shell.card, id, target, *is_local_type, value);
		},
		ActiveModal::Comment { ea, repeatable, kind, value } => {
			mount_comment(ui, shell.card, view, id, *ea, *repeatable, kind.as_deref(), value);
		},
		ActiveModal::Search { kind, query, hits, selected, searching } => {
			mount_search(ui, shell.card, view, id, *kind, query, hits, *selected, *searching);
		},
		ActiveModal::PatchBytes { ea, hex_input } => {
			mount_patch_bytes(ui, shell.card, view, id, *ea, hex_input);
		},
		ActiveModal::Calculator { expr } => {
			mount_calculator(ui, shell.card, view, id, expr);
		},
		ActiveModal::StructOffset { ea, op_index, query, selected, delta } => {
			mount_struct_offset(ui, shell.card, view, id, *ea, *op_index, query, *selected, *delta);
		},
		ActiveModal::DeclareStruct { ea, query, selected } => {
			mount_declare_struct(ui, shell.card, view, id, *ea, query, *selected);
		},
		ActiveModal::EnumPicker { ea, op_index, query, selected } => {
			mount_enum_picker(ui, shell.card, view, id, *ea, *op_index, query, *selected);
		},
		ActiveModal::EditFunction { ea, start_hex, end_hex, noreturn, library, thunk } => {
			mount_edit_function(
				ui, shell.card, view, id, *ea, start_hex, end_hex, *noreturn, *library, *thunk,
			);
		},
		ActiveModal::EditSegment { ea, name, class, perms } => {
			mount_edit_segment(ui, shell.card, view, id, *ea, name, class, perms);
		},
		ActiveModal::RebaseProgram { delta_hex } => {
			mount_rebase_program(ui, shell.card, view, id, delta_hex);
		},
		ActiveModal::Assemble { ea, text } => {
			mount_assemble(ui, shell.card, view, id, *ea, text);
		},
		ActiveModal::MakeArray { ea, count_str } => {
			mount_make_array(ui, shell.card, view, id, *ea, count_str);
		},
		ActiveModal::MapLvar { func_ea, src_name, selected } => {
			mount_map_lvar(ui, shell.card, view, id, *func_ea, src_name, *selected);
		},
		ActiveModal::ManualOperand { ea, op_index, text } => {
			mount_manual_operand(ui, shell.card, view, id, *ea, *op_index, text);
		},
		ActiveModal::ExportFile { kind, path } => {
			mount_export_file(ui, shell.card, id, *kind, path);
		},
		ActiveModal::LoadHeader { path } => {
			mount_load_header(ui, shell.card, id, path);
		},
		ActiveModal::RunScript { path } => {
			mount_run_script(ui, shell.card, id, path);
		},
		ActiveModal::BookmarkNote { ea, note } => {
			mount_bookmark_note(ui, shell.card, view, id, *ea, note);
		},
		ActiveModal::JumpBookmark { query, selected } => {
			mount_jump_bookmark(ui, shell.card, view, block, id, query, *selected);
		},
		ActiveModal::SetLvarType { func_ea, name, decl } => {
			mount_set_lvar_type(ui, shell.card, view, id, *func_ea, name, decl);
		},
		ActiveModal::SetLvarComment { func_ea, name, text } => {
			mount_set_lvar_comment(ui, shell.card, view, id, *func_ea, name, text);
		},
		ActiveModal::RenameStackVar { func_ea, offset, name } => {
			mount_rename_stack_var(ui, shell.card, view, id, *func_ea, *offset, name);
		},
		ActiveModal::SetStackVarType { func_ea, offset, decl } => {
			mount_set_stack_var_type(ui, shell.card, view, id, *func_ea, *offset, decl);
		},
		ActiveModal::RenameRegister { func_ea, reg, name } => {
			mount_rename_register(ui, shell.card, view, id, *func_ea, reg, name);
		},
		ActiveModal::SetSpDelta { func_ea, ea, delta_str } => {
			mount_set_sp_delta(ui, shell.card, view, id, *func_ea, *ea, delta_str);
		},
		ActiveModal::ForceCallType { func_ea, call_ea, decl } => {
			mount_force_call_type(ui, shell.card, view, id, *func_ea, *call_ea, decl);
		},
	}
}

/// Updates dynamic parts of an already-mounted modal without recreating inputs.
fn patch_modal(ui: &mut Ui<Tern>, view: &DisasmView, block: &DisasmBlock, id: u64, card: NodeId) {
	match &view.modal {
		ActiveModal::Jump { query, selected } => {
			if let Some(list) = find_slot(ui, card, "list") {
				fill_jump_list(ui, list, view, block, id, query, *selected);
			}
		},
		ActiveModal::Xrefs { ea, show_from, filter, selected } => {
			if let Some(seg) = find_slot(ui, card, "seg") {
				sync_xref_tabs(ui, seg, view, *ea, *show_from);
			}
			if let Some(list) = find_slot(ui, card, "list") {
				fill_xref_list(ui, list, view, id, *ea, *show_from, filter, *selected);
			}
		},
		ActiveModal::Comment { repeatable, kind, .. } => {
			if let Some(tog) = find_slot(ui, card, "toggle") {
				ui.toggle_class(tog, "on", *repeatable);
			}
			if let Some(badge) = find_slot(ui, card, "badge") {
				ui.set_text(badge, comment_slot_label(kind.as_deref(), *repeatable));
			}
		},
		ActiveModal::Search { kind, hits, selected, searching, .. } => {
			if let Some(seg) = find_slot(ui, card, "seg") {
				sync_search_tabs(ui, seg, *kind);
			}
			if let Some(dir) = find_slot(ui, card, "dir") {
				sync_search_dir(ui, dir, view.search_backward);
			}
			if let Some(status) = find_slot(ui, card, "status") {
				ui.set_text(status, &search_status_text(*searching, hits.len()));
			}
			if let Some(list) = find_slot(ui, card, "list") {
				fill_search_list(ui, list, view, id, hits, *selected, *searching);
			}
		},
		ActiveModal::PatchBytes { hex_input, .. } => {
			if let Some(status) = find_slot(ui, card, "status") {
				let (msg, is_err) = patch_preview_text(hex_input);
				let is_ok = !is_err && !hex_input.trim().is_empty();
				ui.set_text(status, &msg);
				ui.toggle_class(status, "is-err", is_err);
				ui.toggle_class(status, "is-ok", is_ok);
			}
		},
		ActiveModal::Calculator { expr } => {
			if let Some(grid) = find_slot(ui, card, "calc") {
				fill_calculator_results(ui, grid, view, expr);
			}
			if let Some(jmp) = find_slot(ui, card, "jump_btn") {
				let has_val = active_calc_result(view, expr).is_some_and(|r| r.ok && r.value.is_some());
				ui.toggle_class(jmp, "hidden", !has_val);
			}
		},
		ActiveModal::StructOffset { ea, op_index, query, selected, delta } => {
			if let Some(list) = find_slot(ui, card, "list") {
				fill_struct_offset_list(ui, list, view, id, *ea, *op_index, query, *selected, *delta);
			}
		},
		ActiveModal::DeclareStruct { ea, query, selected } => {
			if let Some(list) = find_slot(ui, card, "list") {
				fill_declare_struct_list(ui, list, view, id, *ea, query, *selected);
			}
		},
		ActiveModal::EnumPicker { ea, op_index, query, selected } => {
			if let Some(list) = find_slot(ui, card, "list") {
				fill_enum_picker_list(ui, list, view, id, *ea, *op_index, query, *selected);
			}
		},
		ActiveModal::EditFunction { noreturn, library, thunk, .. } => {
			if let Some(toggles) = find_slot(ui, card, "toggles") {
				sync_func_toggles(ui, toggles, *noreturn, *library, *thunk);
			}
		},
		ActiveModal::RebaseProgram { delta_hex } => {
			if let Some(status) = find_slot(ui, card, "status") {
				let (msg, is_ok, is_err) = rebase_preview_text(view, delta_hex);
				ui.set_text(status, &msg);
				ui.toggle_class(status, "is-ok", is_ok);
				ui.toggle_class(status, "is-err", is_err);
			}
		},
		ActiveModal::Assemble { ea, .. } => {
			if let Some(status) = find_slot(ui, card, "status") {
				let (msg, is_ok, is_err) = assemble_preview_text(view, *ea);
				ui.set_text(status, &msg);
				ui.toggle_class(status, "is-ok", is_ok);
				ui.toggle_class(status, "is-err", is_err);
			}
		},
		ActiveModal::MapLvar { func_ea, src_name, selected } => {
			if let Some(list) = find_slot(ui, card, "list") {
				fill_map_lvar_list(ui, list, view, id, *func_ea, src_name, *selected);
			}
		},
		ActiveModal::ExportFile { kind, .. } => {
			if let Some(kinds) = find_slot(ui, card, "kinds") {
				sync_export_kinds(ui, kinds, *kind);
			}
		},
		ActiveModal::JumpBookmark { query, selected } => {
			if let Some(list) = find_slot(ui, card, "list") {
				fill_bookmark_list(ui, list, view, block, id, query, *selected);
			}
		},
		ActiveModal::None
		| ActiveModal::Rename { .. }
		| ActiveModal::SetType { .. }
		| ActiveModal::EditSegment { .. }
		| ActiveModal::MakeArray { .. }
		| ActiveModal::ManualOperand { .. }
		| ActiveModal::LoadHeader { .. }
		| ActiveModal::RunScript { .. }
		| ActiveModal::BookmarkNote { .. }
		| ActiveModal::SetLvarType { .. }
		| ActiveModal::SetLvarComment { .. }
		| ActiveModal::RenameStackVar { .. }
		| ActiveModal::SetStackVarType { .. }
		| ActiveModal::RenameRegister { .. }
		| ActiveModal::SetSpDelta { .. }
		| ActiveModal::ForceCallType { .. } => {},
	}
}

// ---------------------------------------------------------------------------
// 1. Jump Anywhere (`G`)
// ---------------------------------------------------------------------------

fn mount_jump(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	block: &DisasmBlock,
	id: u64,
	query: &str,
	selected: usize,
) {
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{"Jump anywhere"}</span>
				<span class="da-modal-kbd">{"G"}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="0x401000, main+0x10, off:0x100, symbol, string, segment…" autocomplete="off" spellcheck="false"/>
			</div>
			<div ref=list class="da-modal-list" data-slot="list"/>
		</div>
	);

	ui.set_input_value(r.input, query);
	ui.focus(r.input);
	fill_jump_list(ui, r.list, view, block, id, query, selected);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let q = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::Jump { query, selected } = &mut v.modal
		{
			*query = q;
			*selected = 0;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	});
}

fn fill_jump_list(
	ui: &mut Ui<Tern>,
	list: NodeId,
	view: &DisasmView,
	block: &DisasmBlock,
	id: u64,
	query: &str,
	selected: usize,
) {
	ui.clear_children(list);
	let items = jump_candidates(view, block, query);
	if items.is_empty() {
		ui!(ui, list => <div class="da-modal-empty">{"No matching addresses or symbols"}</div>);
		return;
	}
	let sel = selected.min(items.len().saturating_sub(1));
	for (idx, item) in items.into_iter().enumerate() {
		let is_sel = idx == sel;
		let ea_str = view.fmt_ea(item.ea);
		let row = ui!(ui, list =>
			<div class="da-modal-row" class:on={is_sel}>
				<span class="da-modal-tag">{item.kind}</span>
				<span class="da-modal-row-lbl">{item.label}</span>
				if !item.detail.is_empty() {
					<span class="da-modal-row-sub">{item.detail}</span>
				}
				<span class="da-modal-row-ea mono">{ea_str}</span>
			</div>
		)
		.root;
		let ea = item.ea;
		ui.on(row, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			super::jump_to(app, id, ea);
			super::close_modal(app, id);
		});
	}
}

fn jump_candidates(view: &DisasmView, block: &DisasmBlock, raw_query: &str) -> Vec<JumpItem> {
	let q = raw_query.trim();
	let mut items = Vec::new();
	let mut seen_names: HashSet<(u64, String)> = HashSet::default();

	// File offset syntax (`off:0x100`, `offset:256`).
	if let Some(off) = parse_file_offset(q) {
		let ea = file_offset_to_ea(view, off);
		items.push(JumpItem {
			ea,
			kind: "Off",
			label: format!("File offset 0x{off:x}"),
			detail: view.fmt_ea(ea),
			score: 10_000,
		});
	} else if let Some(ea) = parse_hex_ea(q) {
		items.push(JumpItem {
			ea,
			kind: "Addr",
			label: format!("Jump to {}", view.fmt_ea(ea)),
			detail: String::new(),
			score: 10_000,
		});
	} else if let Some(ea) = eval_jump_expr(view, q) {
		let detail = view.symbol_at(ea).unwrap_or_default();
		items.push(JumpItem {
			ea,
			kind: "Expr",
			label: format!("{q} = {}", view.fmt_ea(ea)),
			detail,
			score: 9_900,
		});
	}

	let ql = q.to_ascii_lowercase();

	for mark in &block.bookmarks {
		let label = if mark.note.is_empty() {
			view.fmt_ea(mark.ea)
		} else {
			mark.note.clone()
		};
		if let Some(score) = match_score(&ql, &label, Some(mark.ea)) {
			items.push(JumpItem {
				ea: mark.ea,
				kind: "Mark",
				label,
				detail: String::new(),
				score: score + 40,
			});
		}
	}

	for func in &view.sidebar.functions {
		let label = func.demangled.as_deref().unwrap_or(&func.name);
		let score =
			match_score(&ql, label, Some(func.ea)).or_else(|| match_score(&ql, &func.name, None));
		if let Some(score) = score {
			seen_names.insert((func.ea, func.name.clone()));
			items.push(JumpItem {
				ea:     func.ea,
				kind:   "Func",
				label:  label.to_owned(),
				detail: func.seg.clone(),
				score:  score + 30,
			});
		}
	}

	for name in &view.names.items {
		if seen_names.contains(&(name.ea, name.name.clone())) {
			continue;
		}
		let label = name.demangled.as_deref().unwrap_or(&name.name);
		let score =
			match_score(&ql, label, Some(name.ea)).or_else(|| match_score(&ql, &name.name, None));
		if let Some(score) = score {
			seen_names.insert((name.ea, name.name.clone()));
			items.push(JumpItem {
				ea:     name.ea,
				kind:   "Name",
				label:  label.to_owned(),
				detail: name.seg.clone(),
				score:  score + 28,
			});
		}
	}

	for exp in &view.sidebar.exports {
		if seen_names.contains(&(exp.ea, exp.name.clone())) {
			continue;
		}
		if let Some(score) = match_score(&ql, &exp.name, Some(exp.ea)) {
			items.push(JumpItem {
				ea:     exp.ea,
				kind:   "Export",
				label:  exp.name.clone(),
				detail: String::new(),
				score:  score + 25,
			});
		}
	}

	for imp in &view.sidebar.imports {
		if seen_names.contains(&(imp.ea, imp.name.clone())) {
			continue;
		}
		if let Some(score) = match_score(&ql, &imp.name, Some(imp.ea)) {
			items.push(JumpItem {
				ea:     imp.ea,
				kind:   "Import",
				label:  imp.name.clone(),
				detail: imp.module.clone(),
				score:  score + 20,
			});
		}
	}

	if !ql.is_empty() {
		for s in &view.sidebar.strings {
			if let Some(score) = match_score(&ql, &s.text, Some(s.ea)) {
				let preview = format!("\"{}\"", truncate_str(&s.text, 48));
				items.push(JumpItem {
					ea:     s.ea,
					kind:   "Str",
					label:  preview,
					detail: s.seg.clone(),
					score:  score + 18,
				});
			}
		}
	}

	for seg in &view.sidebar.segments {
		if let Some(score) = match_score(&ql, &seg.name, Some(seg.start_ea)) {
			items.push(JumpItem {
				ea:     seg.start_ea,
				kind:   "Seg",
				label:  seg.name.clone(),
				detail: seg.perm.clone(),
				score:  score + 15,
			});
		}
	}

	items.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.ea.cmp(&b.ea)));
	items.truncate(MAX_JUMP_RESULTS);
	items
}

// ---------------------------------------------------------------------------
// 2. Cross-References (`X` / `Ctrl+X`)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn mount_xrefs(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	show_from: bool,
	filter: &str,
	selected: usize,
) {
	let title = format!("Cross-references · {}", view.fmt_ea(ea));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<div ref=seg class="da-modal-seg" data-slot="seg">
					<button ref=btn_to class="da-modal-seg-btn" data-dir="to">{"To"}</button>
					<button ref=btn_from class="da-modal-seg-btn" data-dir="from">{"From"}</button>
				</div>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in" placeholder="Filter by address, function, kind, or preview…" autocomplete="off" spellcheck="false"/>
			</div>
			<div ref=list class="da-modal-list" data-slot="list"/>
		</div>
	);

	ui.set_input_value(r.input, filter);
	ui.focus(r.input);
	sync_xref_tabs(ui, r.seg, view, ea, show_from);
	fill_xref_list(ui, r.list, view, id, ea, show_from, filter, selected);

	ui.on(r.btn_to, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		set_xref_dir(app, id, false);
	});
	ui.on(r.btn_from, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		set_xref_dir(app, id, true);
	});
	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let q = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::Xrefs { filter, selected, .. } = &mut v.modal
		{
			*filter = q;
			*selected = 0;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	});
}

fn sync_xref_tabs(ui: &mut Ui<Tern>, seg: NodeId, view: &DisasmView, ea: u64, show_from: bool) {
	let (to_n, from_n) = view
		.inspector
		.xrefs
		.as_ref()
		.filter(|x| x.ea == ea || x.ea == 0)
		.map_or((0, 0), |x| (x.to.len(), x.from.len()));
	for child in ui.children(seg).to_vec() {
		if attr_eq(ui, child, "data-dir", "to") {
			ui.set_text(child, &format!("To ({to_n})"));
			ui.toggle_class(child, "on", !show_from);
		} else if attr_eq(ui, child, "data-dir", "from") {
			ui.set_text(child, &format!("From ({from_n})"));
			ui.toggle_class(child, "on", show_from);
		}
	}
}

#[allow(clippy::too_many_arguments)]
fn fill_xref_list(
	ui: &mut Ui<Tern>,
	list: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	show_from: bool,
	filter: &str,
	selected: usize,
) {
	ui.set_attr(list, "data-xref-rev", view.inspector.rev.to_string());
	ui.clear_children(list);
	let entries = filtered_xrefs(view, ea, show_from, filter);
	if entries.is_empty() {
		let msg = if view.inspector.xrefs.as_ref().is_none_or(|x| x.ea != ea) {
			"Loading cross-references…"
		} else if show_from {
			"No outgoing references"
		} else {
			"No incoming references"
		};
		ui!(ui, list => <div class="da-modal-empty">{msg}</div>);
		return;
	}
	let sel = selected.min(entries.len().saturating_sub(1));
	for (idx, entry) in entries.into_iter().enumerate() {
		let is_sel = idx == sel;
		let ea_str = view.fmt_ea(entry.ea);
		let func = entry.func.unwrap_or_else(|| String::from("—"));
		let kind = if entry.kind.is_empty() {
			String::from("ref")
		} else {
			entry.kind
		};
		let preview = entry.preview;
		let row = ui!(ui, list =>
			<div class="da-modal-row da-xref-row" class:on={is_sel}>
				<span class="da-modal-row-ea mono">{ea_str}</span>
				<span class="da-xref-func">{func}</span>
				<span class="da-modal-tag">{kind}</span>
				<span class="da-xref-prev mono">{preview}</span>
			</div>
		)
		.root;
		let target_ea = entry.ea;
		ui.on(row, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			super::jump_to(app, id, target_ea);
			super::close_modal(app, id);
		});
	}
}

fn filtered_xrefs(view: &DisasmView, ea: u64, show_from: bool, filter: &str) -> Vec<XrefEntry> {
	let Some(xr) = view
		.inspector
		.xrefs
		.as_ref()
		.filter(|x| x.ea == ea || x.ea == 0)
	else {
		return Vec::new();
	};
	let src = if show_from { &xr.from } else { &xr.to };
	let ql = filter.trim().to_ascii_lowercase();
	if ql.is_empty() {
		return src.clone();
	}
	src.iter()
		.filter(|e| {
			view.fmt_ea(e.ea).to_ascii_lowercase().contains(&ql)
				|| e
					.func
					.as_deref()
					.is_some_and(|f| f.to_ascii_lowercase().contains(&ql))
				|| e.kind.to_ascii_lowercase().contains(&ql)
				|| e.preview.to_ascii_lowercase().contains(&ql)
		})
		.cloned()
		.collect()
}

fn set_xref_dir(app: &mut Tern, id: u64, from: bool) {
	if let Some(v) = app.stage.disasm_mut(id)
		&& let ActiveModal::Xrefs { show_from, selected, .. } = &mut v.modal
	{
		*show_from = from;
		*selected = 0;
		v.modal_rev = v.modal_rev.wrapping_add(1);
	}
	app.render();
}

fn toggle_xref_dir(app: &mut Tern, id: u64) {
	if let Some(v) = app.stage.disasm_mut(id)
		&& let ActiveModal::Xrefs { show_from, selected, .. } = &mut v.modal
	{
		*show_from = !*show_from;
		*selected = 0;
		v.modal_rev = v.modal_rev.wrapping_add(1);
	}
	app.render();
}

// ---------------------------------------------------------------------------
// 3. Rename (`N`)
// ---------------------------------------------------------------------------

fn mount_rename(
	ui: &mut Ui<Tern>,
	card: NodeId,
	id: u64,
	target: &str,
	lvar_func: Option<u64>,
	old_name: &str,
	value: &str,
) {
	let title = if lvar_func.is_some() {
		"Rename variable"
	} else {
		"Rename symbol"
	};
	let sub = if old_name.is_empty() {
		target.to_owned()
	} else {
		old_name.to_owned()
	};
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-sub mono">{sub}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="New symbol name…" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Rename"}</button>
			</div>
		</div>
	);

	let initial = if value.is_empty() { old_name } else { value };
	ui.set_input_value(r.input, initial);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::Rename { value, .. } = &mut v.modal
		{
			*value = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 4. Set Type (`Y`)
// ---------------------------------------------------------------------------

fn mount_set_type(
	ui: &mut Ui<Tern>,
	card: NodeId,
	id: u64,
	target: &str,
	is_local_type: bool,
	value: &str,
) {
	let title = if is_local_type {
		"Edit local type"
	} else {
		"Set C declaration"
	};
	let ph = if is_local_type {
		"struct Foo {\n    uint64_t a;\n    uint32_t b;\n};"
	} else {
		"int __fastcall foo(const char *s, size_t n);"
	};
	let hint = if is_local_type {
		"⌘⏎ apply"
	} else {
		"⏎ apply"
	};
	let rows = if is_local_type { "6" } else { "3" };

	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				if !target.is_empty() {
					<span class="da-modal-sub mono">{target.to_owned()}</span>
				}
			</div>
			<div class="da-modal-field">
				<textarea ref=area class="da-modal-area mono" rows={rows} placeholder={ph} spellcheck="false"/>
			</div>
			<div class="da-modal-foot">
				<span class="da-modal-hint">{hint}</span>
				<span class="da-modal-sp"/>
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Apply"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.area, value);
	ui.focus(r.area);

	ui.on(r.area, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::SetType { value, .. } = &mut v.modal
		{
			*value = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 5. Comment (`;` / `:` / `I` / `Shift+I` / `/`)
// ---------------------------------------------------------------------------

fn comment_slot_label(kind: Option<&str>, repeatable: bool) -> &'static str {
	match kind {
		Some("anterior") => "Anterior (I)",
		Some("posterior") => "Posterior (Shift+I)",
		Some("pseudo") => "Pseudocode (/)",
		Some("repeatable") => "Repeatable (;)",
		Some("regular") => "Regular (:)",
		_ if repeatable => "Repeatable (;)",
		_ => "Regular (:)",
	}
}

#[allow(clippy::too_many_arguments)]
fn mount_comment(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	repeatable: bool,
	kind: Option<&str>,
	value: &str,
) {
	let title = format!("Comment · {}", view.fmt_ea(ea));
	let slot_lbl = comment_slot_label(kind, repeatable);
	let can_toggle_rpt = !matches!(kind, Some("anterior" | "posterior" | "pseudo"));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<div class="da-modal-toggles">
					<span ref=badge class="da-modal-tag" data-slot="badge">{slot_lbl}</span>
					if can_toggle_rpt {
						<button ref=toggle class="btn sm da-modal-toggle" class:on={repeatable} data-slot="toggle">{"Repeatable"}</button>
					}
				</div>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in" placeholder="Comment text (leave empty to clear)…" autocomplete="off"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Save"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, value);
	ui.focus(r.input);

	if let Some(tog) = r.toggle {
		ui.on(tog, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			if let Some(v) = app.stage.disasm_mut(id)
				&& let ActiveModal::Comment { repeatable, kind, .. } = &mut v.modal
			{
				*repeatable = !*repeatable;
				*kind = Some(String::from(if *repeatable { "repeatable" } else { "regular" }));
				v.modal_rev = v.modal_rev.wrapping_add(1);
			}
			app.render();
		});
	}
	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::Comment { value, .. } = &mut v.modal
		{
			*value = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 6. Search (`⌘F` / `Alt+T` / `Alt+B` / `Alt+I`)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn mount_search(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	kind: SearchKind,
	query: &str,
	hits: &[SearchHit],
	selected: usize,
	searching: bool,
) {
	let ph = search_placeholder(kind);
	let status_txt = search_status_text(searching, hits.len());
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{"Search binary"}</span>
				<div class="da-modal-toggles">
					<div ref=seg class="da-modal-seg" data-slot="seg">
						<button ref=btn_text class="da-modal-seg-btn" data-kind="text">{"Text"}</button>
						<button ref=btn_bytes class="da-modal-seg-btn" data-kind="bytes">{"Bytes"}</button>
						<button ref=btn_imm class="da-modal-seg-btn" data-kind="imm">{"Immediate"}</button>
					</div>
					<div ref=dir class="da-modal-seg" data-slot="dir">
						<button ref=btn_down class="da-modal-seg-btn" data-dir="down" title="Search downward (forward)">{"↓ Down"}</button>
						<button ref=btn_up class="da-modal-seg-btn" data-dir="up" title="Search upward (backward)">{"↑ Up"}</button>
					</div>
				</div>
			</div>
			<div class="da-modal-field row">
				<input ref=input class="da-modal-in mono" placeholder={ph} autocomplete="off" spellcheck="false"/>
				<button ref=go class="btn sm accent">{"Find"}</button>
			</div>
			<div ref=status class="da-modal-status" data-slot="status">{status_txt}</div>
			<div ref=list class="da-modal-list" data-slot="list"/>
		</div>
	);

	ui.set_input_value(r.input, query);
	ui.focus(r.input);
	sync_search_tabs(ui, r.seg, kind);
	sync_search_dir(ui, r.dir, view.search_backward);
	fill_search_list(ui, r.list, view, id, hits, selected, searching);

	let input_node = r.input;
	for (btn, k) in [
		(r.btn_text, SearchKind::Text),
		(r.btn_bytes, SearchKind::Bytes),
		(r.btn_imm, SearchKind::Immediate),
	] {
		ui.on(btn, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			if let Some(v) = app.stage.disasm_mut(id)
				&& let ActiveModal::Search { kind, hits, selected, searching, .. } = &mut v.modal
			{
				*kind = k;
				hits.clear();
				*selected = 0;
				*searching = false;
				v.modal_rev = v.modal_rev.wrapping_add(1);
			}
			app.ui
				.set_attr(input_node, "placeholder", search_placeholder(k));
			app.render();
		});
	}

	for (btn, backward) in [(r.btn_down, false), (r.btn_up, true)] {
		ui.on(btn, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			if let Some(v) = app.stage.disasm_mut(id) {
				v.search_backward = backward;
				v.modal_rev = v.modal_rev.wrapping_add(1);
			}
			app.render();
		});
	}

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let q = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::Search { query, hits, selected, searching, .. } = &mut v.modal
		{
			*query = q;
			if !hits.is_empty() || *searching {
				hits.clear();
				*selected = 0;
				*searching = false;
				v.modal_rev = v.modal_rev.wrapping_add(1);
			}
		}
	});
	ui.on(r.go, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		execute_search(app, id);
	});
}

const fn search_placeholder(kind: SearchKind) -> &'static str {
	match kind {
		SearchKind::Text => "Search disassembly, strings, or symbols…",
		SearchKind::Bytes => "Hex pattern with optional ?? wildcards (e.g. 48 8b ?? 24)",
		SearchKind::Immediate => "Immediate constant (e.g. 0xdeadbeef or 42)",
	}
}

fn search_status_text(searching: bool, count: usize) -> String {
	if searching {
		String::from("Searching…")
	} else if count == 0 {
		String::from("Press Enter to search · Ctrl+T repeats last search")
	} else if count == 1 {
		String::from("1 match")
	} else {
		format!("{count} matches")
	}
}

fn sync_search_tabs(ui: &mut Ui<Tern>, seg: NodeId, kind: SearchKind) {
	let cur = match kind {
		SearchKind::Text => "text",
		SearchKind::Bytes => "bytes",
		SearchKind::Immediate => "imm",
	};
	for child in ui.children(seg).to_vec() {
		let on = attr_eq(ui, child, "data-kind", cur);
		ui.toggle_class(child, "on", on);
	}
}

fn sync_search_dir(ui: &mut Ui<Tern>, dir: NodeId, backward: bool) {
	let cur = if backward { "up" } else { "down" };
	for child in ui.children(dir).to_vec() {
		let on = attr_eq(ui, child, "data-dir", cur);
		ui.toggle_class(child, "on", on);
	}
}

fn fill_search_list(
	ui: &mut Ui<Tern>,
	list: NodeId,
	view: &DisasmView,
	id: u64,
	hits: &[SearchHit],
	selected: usize,
	searching: bool,
) {
	ui.clear_children(list);
	if searching {
		ui!(ui, list => <div class="da-modal-empty">{"Searching binary…"}</div>);
		return;
	}
	if hits.is_empty() {
		return;
	}
	let sel = selected.min(hits.len().saturating_sub(1));
	for (idx, hit) in hits.iter().enumerate() {
		let is_sel = idx == sel;
		let ea_str = view.fmt_ea(hit.ea);
		let ctx = hit.context.clone();
		let prev = hit.preview.clone();
		let row = ui!(ui, list =>
			<div class="da-modal-row da-hit-row" class:on={is_sel}>
				<span class="da-modal-row-ea mono">{ea_str}</span>
				if !ctx.is_empty() {
					<span class="da-xref-func">{ctx}</span>
				}
				<span class="da-xref-prev mono">{prev}</span>
			</div>
		)
		.root;
		let ea = hit.ea;
		ui.on(row, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			super::jump_to(app, id, ea);
			super::close_modal(app, id);
		});
	}
}

fn execute_search(app: &mut Tern, id: u64) {
	let Some((kind, query, seq)) = app.stage.disasm_mut(id).and_then(|v| {
		let rev = v.modal_rev.wrapping_add(1);
		if let ActiveModal::Search { kind, query, hits, selected, searching } = &mut v.modal {
			let q = query.trim().to_owned();
			if q.is_empty() {
				return None;
			}
			let k = *kind;
			hits.clear();
			*selected = 0;
			*searching = true;
			v.last_search_kind = k;
			v.last_search_query = q.clone();
			v.modal_rev = rev;
			Some((k, q, rev))
		} else {
			None
		}
	}) else {
		return;
	};
	super::submit_op(
		app,
		id,
		DisasmOp::Search { kind, query, limit: MAX_SEARCH_HITS },
		PendingKind::Search { seq },
	);
	app.render();
}

// ---------------------------------------------------------------------------
// 7. Patch Bytes
// ---------------------------------------------------------------------------

fn mount_patch_bytes(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	hex_input: &str,
) {
	let title = format!("Patch bytes · {}", view.fmt_ea(ea));
	let (preview, is_err) = patch_preview_text(hex_input);
	let is_ok = !is_err && !hex_input.trim().is_empty();

	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="90 90 90 (hex bytes)" autocomplete="off" spellcheck="false"/>
			</div>
			<div ref=status class="da-modal-status da-patch-status" class:is-err={is_err} class:is-ok={is_ok} data-slot="status">{preview}</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Patch"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, hex_input);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::PatchBytes { hex_input, .. } = &mut v.modal
		{
			*hex_input = val;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 8. Expression Calculator (`?`)
// ---------------------------------------------------------------------------

fn mount_calculator(ui: &mut Ui<Tern>, card: NodeId, view: &DisasmView, id: u64, expr: &str) {
	let has_val = active_calc_result(view, expr).is_some_and(|r| r.ok && r.value.is_some());
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{"Expression calculator"}</span>
				<span class="da-modal-kbd">{"?"}</span>
			</div>
			<div class="da-modal-field row">
				<input ref=input class="da-modal-in mono" placeholder="0x401000 + 0x20, main + 16, $ - base, ~0xff…" autocomplete="off" spellcheck="false"/>
				<button ref=eval_btn class="btn sm">{"Eval"}</button>
			</div>
			<div ref=grid class="da-calc-grid" data-slot="calc"/>
			<div class="da-modal-foot">
				<span class="da-modal-hint">{"Click any value to copy · ⌘⏎ jump"}</span>
				<span class="da-modal-sp"/>
				<button ref=close_btn class="btn sm quiet">{"Close"}</button>
				<button ref=jump_btn class="btn sm accent" class:hidden={!has_val} data-slot="jump_btn">{"Jump to Result"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, expr);
	ui.focus(r.input);
	fill_calculator_results(ui, r.grid, view, expr);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::Calculator { expr } = &mut v.modal
		{
			*expr = val.clone();
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		run_calculator_eval(app, id, val);
	});
	ui.on(r.eval_btn, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		let expr = app
			.stage
			.disasm(id)
			.and_then(|v| match &v.modal {
				ActiveModal::Calculator { expr } => Some(expr.clone()),
				_ => None,
			})
			.unwrap_or_default();
		run_calculator_eval(app, id, expr);
	});
	ui.on(r.close_btn, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.jump_btn, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		jump_calculator_result(app, id);
	});
}

fn run_calculator_eval(app: &mut Tern, id: u64, expr: String) {
	let trimmed = expr.trim().to_owned();
	if trimmed.is_empty() {
		if let Some(v) = app.stage.disasm_mut(id) {
			v.calc_expr.clear();
			v.calc_result = None;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
		return;
	}
	let is_ready = app
		.stage
		.disasm(id)
		.is_some_and(|v| v.phase == BackendPhase::Ready);
	if is_ready {
		super::eval_calculator(app, id, trimmed);
	} else {
		if let Some(v) = app.stage.disasm_mut(id) {
			v.calc_expr = trimmed.clone();
			v.calc_result = Some(eval_expr_static(v, &trimmed));
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	}
}

fn jump_calculator_result(app: &mut Tern, id: u64) {
	let target = app.stage.disasm(id).and_then(|v| {
		let expr = match &v.modal {
			ActiveModal::Calculator { expr } => expr.as_str(),
			_ => return None,
		};
		active_calc_result(v, expr).and_then(|r| if r.ok { r.value } else { None })
	});
	if let Some(ea) = target {
		super::jump_to(app, id, ea);
		super::close_modal(app, id);
	}
}

fn active_calc_result(view: &DisasmView, expr: &str) -> Option<EvalExprResult> {
	let trimmed = expr.trim();
	if trimmed.is_empty() {
		return None;
	}
	if let Some(res) = &view.calc_result
		&& res.expr.trim() == trimmed
	{
		return Some(res.clone());
	}
	Some(eval_expr_static(view, trimmed))
}

fn fill_calculator_results(ui: &mut Ui<Tern>, grid: NodeId, view: &DisasmView, expr: &str) {
	ui.clear_children(grid);
	let Some(res) = active_calc_result(view, expr) else {
		ui!(ui, grid =>
			<div class="da-modal-empty">{"Enter an expression using hex, decimal, binary, operators, $, or symbols"}</div>
		);
		return;
	};
	if !res.ok {
		let err = res
			.error
			.unwrap_or_else(|| String::from("Invalid expression"));
		ui!(ui, grid => <div class="da-modal-status is-err">{err}</div>);
		return;
	}

	let dec_display = match res.signed {
		Some(s) if s < 0 => format!("{}  (signed: {s})", res.dec),
		_ => res.dec.clone(),
	};
	let ascii_display = if res.ascii.is_empty() {
		String::from("—")
	} else {
		format!("\"{}\"", res.ascii)
	};
	let sym_display = res.symbol.clone().unwrap_or_else(|| String::from("—"));

	let rows: [(&str, String, String); 6] = [
		("Hex", res.hex.clone(), res.hex.clone()),
		("Dec", dec_display, res.dec.clone()),
		("Oct", res.oct.clone(), res.oct.clone()),
		("Bin", res.bin.clone(), res.bin.clone()),
		("ASCII", ascii_display, res.ascii.clone()),
		("Symbol", sym_display, res.symbol.unwrap_or_default()),
	];

	for (label, display, copy_val) in rows {
		let has_copy = !copy_val.is_empty();
		let row = ui!(ui, grid =>
			<div class="da-calc-row" title="Click to copy">
				<span class="da-calc-k">{label}</span>
				<span class="da-calc-v mono">{display}</span>
			</div>
		)
		.root;
		if has_copy {
			let lbl = label.to_owned();
			ui.on(row, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
				ev.stop();
				super::menus::copy_text(app, &copy_val, &lbl);
			});
		}
	}
}

// ---------------------------------------------------------------------------
// 9. Structure Offset (`T`)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn mount_struct_offset(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	op_index: u32,
	query: &str,
	selected: usize,
	delta: i64,
) {
	let title = format!("Structure offset · {} (op {op_index})", view.fmt_ea(ea));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-kbd">{"T"}</span>
			</div>
			<div class="da-modal-field row">
				<input ref=input class="da-modal-in mono" placeholder="Filter struct / union types…" autocomplete="off" spellcheck="false"/>
				<input ref=delta_in class="da-modal-in da-modal-in-sm mono" placeholder="Delta (0)" title="Signed byte delta (e.g. 0, -8, 0x10)" autocomplete="off" spellcheck="false"/>
			</div>
			<div ref=list class="da-modal-list" data-slot="list"/>
		</div>
	);

	ui.set_input_value(r.input, query);
	if delta != 0 {
		ui.set_input_value(r.delta_in, &delta.to_string());
	}
	ui.focus(r.input);
	fill_struct_offset_list(ui, r.list, view, id, ea, op_index, query, selected, delta);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let q = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::StructOffset { query, selected, .. } = &mut v.modal
		{
			*query = q;
			*selected = 0;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	});
	ui.on(r.delta_in, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let raw = app.ui.input_value(ev.target).to_owned();
		let parsed = parse_signed_i64(&raw).unwrap_or(0);
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::StructOffset { delta, .. } = &mut v.modal
		{
			*delta = parsed;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	});
}

#[allow(clippy::too_many_arguments)]
fn fill_struct_offset_list(
	ui: &mut Ui<Tern>,
	list: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	op_index: u32,
	query: &str,
	selected: usize,
	delta: i64,
) {
	ui.set_attr(list, "data-side-rev", view.sidebar.rev.to_string());
	ui.clear_children(list);
	let items = filtered_struct_types(view, query);
	if items.is_empty() {
		ui!(ui, list => <div class="da-modal-empty">{"No matching struct or union types"}</div>);
		return;
	}
	let sel = selected.min(items.len().saturating_sub(1));
	for (idx, ty) in items.into_iter().enumerate() {
		let is_sel = idx == sel;
		let tag = match ty.kind {
			TypeKind::Union => "union",
			_ => "struct",
		};
		let detail = format!("{} fields · {} B", ty.member_count, ty.size);
		let name = ty.name.clone();
		let row = ui!(ui, list =>
			<div class="da-modal-row" class:on={is_sel}>
				<span class="da-modal-tag">{tag}</span>
				<span class="da-modal-row-lbl mono">{ty.name}</span>
				<span class="da-modal-row-sub">{detail}</span>
			</div>
		)
		.root;
		ui.on(row, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			super::submit_op(
				app,
				id,
				DisasmOp::SetOperandReprEx {
					ea,
					op_index,
					repr: OperandRepr::StructOffset,
					target: Some(name.clone()),
					delta: Some(delta),
				},
				PendingKind::Mutation,
			);
			super::close_modal(app, id);
		});
	}
}

// ---------------------------------------------------------------------------
// 10. Declare Struct Variable (`Alt+Q`)
// ---------------------------------------------------------------------------

fn mount_declare_struct(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	query: &str,
	selected: usize,
) {
	let title = format!("Declare struct variable · {}", view.fmt_ea(ea));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-kbd">{"⌥Q"}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="Filter struct / union types…" autocomplete="off" spellcheck="false"/>
			</div>
			<div ref=list class="da-modal-list" data-slot="list"/>
		</div>
	);

	ui.set_input_value(r.input, query);
	ui.focus(r.input);
	fill_declare_struct_list(ui, r.list, view, id, ea, query, selected);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let q = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::DeclareStruct { query, selected, .. } = &mut v.modal
		{
			*query = q;
			*selected = 0;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	});
}

fn fill_declare_struct_list(
	ui: &mut Ui<Tern>,
	list: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	query: &str,
	selected: usize,
) {
	ui.set_attr(list, "data-side-rev", view.sidebar.rev.to_string());
	ui.clear_children(list);
	let items = filtered_struct_types(view, query);
	if items.is_empty() {
		ui!(ui, list => <div class="da-modal-empty">{"No matching struct or union types"}</div>);
		return;
	}
	let sel = selected.min(items.len().saturating_sub(1));
	for (idx, ty) in items.into_iter().enumerate() {
		let is_sel = idx == sel;
		let tag = match ty.kind {
			TypeKind::Union => "union",
			_ => "struct",
		};
		let detail = format!("{} fields · {} B", ty.member_count, ty.size);
		let name = ty.name.clone();
		let row = ui!(ui, list =>
			<div class="da-modal-row" class:on={is_sel}>
				<span class="da-modal-tag">{tag}</span>
				<span class="da-modal-row-lbl mono">{ty.name}</span>
				<span class="da-modal-row-sub">{detail}</span>
			</div>
		)
		.root;
		ui.on(row, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			super::submit_op(
				app,
				id,
				DisasmOp::MakeDataEx {
					ea,
					kind: DataKind::Struct,
					struct_name: Some(name.clone()),
					count: None,
				},
				PendingKind::Mutation,
			);
			super::close_modal(app, id);
		});
	}
}

// ---------------------------------------------------------------------------
// 11. Symbolic Enum Picker (`M`)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn mount_enum_picker(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	op_index: u32,
	query: &str,
	selected: usize,
) {
	let title = format!("Symbolic enum constant · {} (op {op_index})", view.fmt_ea(ea));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-kbd">{"M"}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="Filter enum types…" autocomplete="off" spellcheck="false"/>
			</div>
			<div ref=list class="da-modal-list" data-slot="list"/>
		</div>
	);

	ui.set_input_value(r.input, query);
	ui.focus(r.input);
	fill_enum_picker_list(ui, r.list, view, id, ea, op_index, query, selected);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let q = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::EnumPicker { query, selected, .. } = &mut v.modal
		{
			*query = q;
			*selected = 0;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	});
}

#[allow(clippy::too_many_arguments)]
fn fill_enum_picker_list(
	ui: &mut Ui<Tern>,
	list: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	op_index: u32,
	query: &str,
	selected: usize,
) {
	ui.set_attr(list, "data-side-rev", view.sidebar.rev.to_string());
	ui.clear_children(list);
	let items = filtered_enum_types(view, query);
	if items.is_empty() {
		ui!(ui, list => <div class="da-modal-empty">{"No matching enum types"}</div>);
		return;
	}
	let sel = selected.min(items.len().saturating_sub(1));
	for (idx, ty) in items.into_iter().enumerate() {
		let is_sel = idx == sel;
		let detail = format!("{} values", ty.member_count);
		let name = ty.name.clone();
		let row = ui!(ui, list =>
			<div class="da-modal-row" class:on={is_sel}>
				<span class="da-modal-tag">{"enum"}</span>
				<span class="da-modal-row-lbl mono">{ty.name}</span>
				<span class="da-modal-row-sub">{detail}</span>
			</div>
		)
		.root;
		ui.on(row, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			super::submit_op(
				app,
				id,
				DisasmOp::SetOperandReprEx {
					ea,
					op_index,
					repr: OperandRepr::Enum,
					target: Some(name.clone()),
					delta: None,
				},
				PendingKind::Mutation,
			);
			super::close_modal(app, id);
		});
	}
}

fn filtered_struct_types(view: &DisasmView, query: &str) -> Vec<TypeSummary> {
	let ql = query.trim().to_ascii_lowercase();
	let mut out: Vec<(u32, TypeSummary)> = view
		.sidebar
		.types
		.iter()
		.filter(|t| matches!(t.kind, TypeKind::Struct | TypeKind::Union))
		.filter_map(|t| match_score(&ql, &t.name, None).map(|s| (s, t.clone())))
		.collect();
	out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
	out.into_iter()
		.take(MAX_JUMP_RESULTS)
		.map(|(_, t)| t)
		.collect()
}

fn filtered_enum_types(view: &DisasmView, query: &str) -> Vec<TypeSummary> {
	let ql = query.trim().to_ascii_lowercase();
	let mut out: Vec<(u32, TypeSummary)> = view
		.sidebar
		.types
		.iter()
		.filter(|t| t.kind == TypeKind::Enum)
		.filter_map(|t| match_score(&ql, &t.name, None).map(|s| (s, t.clone())))
		.collect();
	out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
	out.into_iter()
		.take(MAX_JUMP_RESULTS)
		.map(|(_, t)| t)
		.collect()
}

// ---------------------------------------------------------------------------
// 12. Edit Function (`Alt+P`)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn mount_edit_function(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	start_hex: &str,
	end_hex: &str,
	noreturn: bool,
	library: bool,
	thunk: bool,
) {
	let title = format!("Edit function · {}", view.fmt_ea(ea));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-kbd">{"⌥P"}</span>
			</div>
			<div class="da-modal-field row">
				<span class="da-modal-lbl">{"Start EA"}</span>
				<input ref=start_in class="da-modal-in mono" placeholder="0x401000" autocomplete="off" spellcheck="false"/>
				<span class="da-modal-lbl">{"End EA"}</span>
				<input ref=end_in class="da-modal-in mono" placeholder="0x401100" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-field">
				<div ref=toggles class="da-modal-toggles" data-slot="toggles">
					<button ref=btn_nr class="btn sm da-modal-toggle" data-flag="noreturn" class:on={noreturn}>{"No Return"}</button>
					<button ref=btn_lib class="btn sm da-modal-toggle" data-flag="library" class:on={library}>{"Library"}</button>
					<button ref=btn_thk class="btn sm da-modal-toggle" data-flag="thunk" class:on={thunk}>{"Thunk"}</button>
				</div>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Apply"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.start_in, start_hex);
	ui.set_input_value(r.end_in, end_hex);
	ui.focus(r.start_in);

	ui.on(r.start_in, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::EditFunction { start_hex, .. } = &mut v.modal
		{
			*start_hex = val;
		}
	});
	ui.on(r.end_in, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::EditFunction { end_hex, .. } = &mut v.modal
		{
			*end_hex = val;
		}
	});
	ui.on(r.btn_nr, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::EditFunction { noreturn, .. } = &mut v.modal
		{
			*noreturn = !*noreturn;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	});
	ui.on(r.btn_lib, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::EditFunction { library, .. } = &mut v.modal
		{
			*library = !*library;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	});
	ui.on(r.btn_thk, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::EditFunction { thunk, .. } = &mut v.modal
		{
			*thunk = !*thunk;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

fn sync_func_toggles(
	ui: &mut Ui<Tern>,
	toggles: NodeId,
	noreturn: bool,
	library: bool,
	thunk: bool,
) {
	for child in ui.children(toggles).to_vec() {
		if attr_eq(ui, child, "data-flag", "noreturn") {
			ui.toggle_class(child, "on", noreturn);
		} else if attr_eq(ui, child, "data-flag", "library") {
			ui.toggle_class(child, "on", library);
		} else if attr_eq(ui, child, "data-flag", "thunk") {
			ui.toggle_class(child, "on", thunk);
		}
	}
}

// ---------------------------------------------------------------------------
// 13. Edit Segment
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn mount_edit_segment(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	name: &str,
	class: &str,
	perms: &str,
) {
	let title = format!("Edit segment · {}", view.fmt_ea(ea));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
			</div>
			<div class="da-modal-field row">
				<span class="da-modal-lbl">{"Name"}</span>
				<input ref=name_in class="da-modal-in mono" placeholder=".text, __TEXT…" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-field row">
				<span class="da-modal-lbl">{"Class"}</span>
				<input ref=class_in class="da-modal-in mono" placeholder="CODE, DATA, BSS, CONST" autocomplete="off" spellcheck="false"/>
			</div>
			<div ref=cls_presets class="da-modal-preset-row"/>
			<div class="da-modal-field row">
				<span class="da-modal-lbl">{"Perms"}</span>
				<input ref=perms_in class="da-modal-in mono" placeholder="r-x, rw-, r--" autocomplete="off" spellcheck="false"/>
			</div>
			<div ref=perm_presets class="da-modal-preset-row"/>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Apply"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.name_in, name);
	ui.set_input_value(r.class_in, class);
	ui.set_input_value(r.perms_in, perms);
	ui.focus(r.name_in);

	let class_in = r.class_in;
	for preset in ["CODE", "DATA", "BSS", "CONST"] {
		let btn = ui!(ui, r.cls_presets =>
			<button class="btn sm quiet">{preset}</button>
		)
		.root;
		ui.on(btn, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			if let Some(v) = app.stage.disasm_mut(id)
				&& let ActiveModal::EditSegment { class, .. } = &mut v.modal
			{
				*class = preset.to_owned();
			}
			app.ui.set_input_value(class_in, preset);
		});
	}

	let perms_in = r.perms_in;
	for preset in ["r-x", "rw-", "r--", "rwx"] {
		let btn = ui!(ui, r.perm_presets =>
			<button class="btn sm quiet mono">{preset}</button>
		)
		.root;
		ui.on(btn, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			if let Some(v) = app.stage.disasm_mut(id)
				&& let ActiveModal::EditSegment { perms, .. } = &mut v.modal
			{
				*perms = preset.to_owned();
			}
			app.ui.set_input_value(perms_in, preset);
		});
	}

	ui.on(r.name_in, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::EditSegment { name, .. } = &mut v.modal
		{
			*name = val;
		}
	});
	ui.on(r.class_in, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::EditSegment { class, .. } = &mut v.modal
		{
			*class = val;
		}
	});
	ui.on(r.perms_in, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::EditSegment { perms, .. } = &mut v.modal
		{
			*perms = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 14. Rebase Program
// ---------------------------------------------------------------------------

fn mount_rebase_program(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	delta_hex: &str,
) {
	let (status_txt, is_ok, is_err) = rebase_preview_text(view, delta_hex);
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{"Rebase program"}</span>
				<span class="da-modal-sub mono">{format!("base {}", view.fmt_ea(view.meta.base_ea))}</span>
			</div>
			<div class="da-modal-warn">
				{"Rebasing shifts all segments, functions, symbols, and cross-references by the signed delta below. Save your database before rebasing."}
			</div>
			<div class="da-modal-field row">
				<span class="da-modal-lbl">{"Delta"}</span>
				<input ref=input class="da-modal-in mono" placeholder="+0x10000, -0x400000, or decimal" autocomplete="off" spellcheck="false"/>
			</div>
			<div ref=status class="da-modal-status" class:is-ok={is_ok} class:is-err={is_err} data-slot="status">{status_txt}</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Rebase"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, delta_hex);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::RebaseProgram { delta_hex } = &mut v.modal
		{
			*delta_hex = val;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

fn rebase_preview_text(view: &DisasmView, delta_hex: &str) -> (String, bool, bool) {
	let trimmed = delta_hex.trim();
	if trimmed.is_empty() {
		return (String::from("Enter a signed hex or decimal byte offset"), false, false);
	}
	match parse_signed_i64(trimmed) {
		Some(delta) => {
			let next_base = view.meta.base_ea.wrapping_add_signed(delta);
			(
				format!("Delta: {}  →  New base: {}", fmt_signed_hex(delta), view.fmt_ea(next_base)),
				delta != 0,
				false,
			)
		},
		None => (String::from("Invalid signed integer (use e.g. 0x10000 or -0x400000)"), false, true),
	}
}

// ---------------------------------------------------------------------------
// 15. Assemble Instruction
// ---------------------------------------------------------------------------

fn mount_assemble(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	text: &str,
) {
	let title = format!("Assemble instruction · {}", view.fmt_ea(ea));
	let (status_txt, is_ok, is_err) = assemble_preview_text(view, ea);
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-sub mono">{view.meta.arch.clone()}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="nop, xor eax, eax, mov rax, 0x1…" autocomplete="off" spellcheck="false"/>
			</div>
			<div ref=status class="da-modal-status mono" class:is-ok={is_ok} class:is-err={is_err} data-slot="status">{status_txt}</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=preview class="btn sm">{"Preview"}</button>
				<button ref=apply class="btn sm accent">{"Patch Instruction"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, text);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::Assemble { text, .. } = &mut v.modal
		{
			*text = val;
		}
	});
	ui.on(r.preview, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		let Some((target_ea, insn)) = app.stage.disasm(id).and_then(|v| match &v.modal {
			ActiveModal::Assemble { ea, text } => Some((*ea, text.trim().to_owned())),
			_ => None,
		}) else {
			return;
		};
		if insn.is_empty() {
			return;
		}
		super::submit_op(
			app,
			id,
			DisasmOp::Assemble { ea: target_ea, text: insn, patch: false },
			PendingKind::Assemble { ea: target_ea, patch: false },
		);
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

fn assemble_preview_text(view: &DisasmView, ea: u64) -> (String, bool, bool) {
	let Some(prev) = view.assemble_preview.as_ref().filter(|p| p.ea == ea) else {
		return (
			String::from("Click Preview to inspect machine bytes, or Patch Instruction to apply"),
			false,
			false,
		);
	};
	if prev.ok {
		let n = prev.bytes.len();
		let noun = if n == 1 { "byte" } else { "bytes" };
		(format!("Assembled ({n} {noun}): {}", prev.hex), true, false)
	} else {
		(
			prev
				.error
				.clone()
				.unwrap_or_else(|| String::from("Assembly failed")),
			false,
			true,
		)
	}
}

// ---------------------------------------------------------------------------
// 16. Make Array (`*`)
// ---------------------------------------------------------------------------

fn mount_make_array(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	count_str: &str,
) {
	let title = format!("Make array · {}", view.fmt_ea(ea));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-kbd">{"*"}</span>
			</div>
			<div class="da-modal-field row">
				<span class="da-modal-lbl">{"Elements"}</span>
				<input ref=input class="da-modal-in mono" placeholder="Element count (e.g. 16 or 0x20)" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Create Array"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, count_str);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::MakeArray { count_str, .. } = &mut v.modal
		{
			*count_str = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 17. Map Local Variable (`=`)
// ---------------------------------------------------------------------------

fn mount_map_lvar(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	func_ea: u64,
	src_name: &str,
	selected: usize,
) {
	let title = format!("Map local variable · {src_name}");
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-kbd">{"="}</span>
			</div>
			<div class="da-modal-status">{format!("Select destination variable in {} to merge `{src_name}` into:", view.fmt_ea(func_ea))}</div>
			<div ref=list class="da-modal-list" data-slot="list"/>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Map Variable"}</button>
			</div>
		</div>
	);

	fill_map_lvar_list(ui, r.list, view, id, func_ea, src_name, selected);

	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

fn map_lvar_candidates(view: &DisasmView, src_name: &str) -> Vec<LocalVarInfo> {
	let Some(func) = view.pseudo.func.as_ref() else {
		return Vec::new();
	};
	func
		.lvars
		.iter()
		.filter(|lv| lv.name != src_name)
		.cloned()
		.collect()
}

fn fill_map_lvar_list(
	ui: &mut Ui<Tern>,
	list: NodeId,
	view: &DisasmView,
	id: u64,
	func_ea: u64,
	src_name: &str,
	selected: usize,
) {
	ui.set_attr(list, "data-pseudo-rev", view.pseudo.rev.to_string());
	ui.clear_children(list);
	let vars = map_lvar_candidates(view, src_name);
	if vars.is_empty() {
		ui!(ui, list => <div class="da-modal-empty">{"No other local variables in this function"}</div>);
		return;
	}
	let sel = selected.min(vars.len().saturating_sub(1));
	for (idx, lv) in vars.into_iter().enumerate() {
		let is_sel = idx == sel;
		let tag = if lv.is_arg { "arg" } else { "var" };
		let dst_name = lv.name.clone();
		let src = src_name.to_owned();
		let detail = if lv.location.is_empty() {
			lv.ty.clone()
		} else {
			format!("{} · {}", lv.ty, lv.location)
		};
		let row = ui!(ui, list =>
			<div class="da-modal-row" class:on={is_sel}>
				<span class="da-modal-tag">{tag}</span>
				<span class="da-modal-row-lbl mono">{lv.name}</span>
				<span class="da-modal-row-sub mono">{detail}</span>
			</div>
		)
		.root;
		ui.on(row, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			super::submit_op(
				app,
				id,
				DisasmOp::MapLvar { func_ea, src_name: src.clone(), dst_name: dst_name.clone() },
				PendingKind::Mutation,
			);
			super::close_modal(app, id);
		});
	}
}

// ---------------------------------------------------------------------------
// 18. Manual Operand (`Alt+F1`)
// ---------------------------------------------------------------------------

fn mount_manual_operand(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	op_index: u32,
	text: &str,
) {
	let title = format!("Manual operand · {} (op {op_index})", view.fmt_ea(ea));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-kbd">{"⌥F1"}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="Custom operand text (leave empty to reset)…" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Apply"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, text);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::ManualOperand { text, .. } = &mut v.modal
		{
			*text = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 19. Export / Produce File (`Shift+E`)
// ---------------------------------------------------------------------------

fn mount_export_file(ui: &mut Ui<Tern>, card: NodeId, id: u64, kind: ExportKind, path: &str) {
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{"Produce / Export file"}</span>
				<span class="da-modal-kbd">{"⇧E"}</span>
			</div>
			<div class="da-modal-field">
				<div ref=kinds class="da-modal-toggles" data-slot="kinds"/>
			</div>
			<div class="da-modal-field row">
				<span class="da-modal-lbl">{"Output"}</span>
				<input ref=input class="da-modal-in mono" placeholder="/path/to/output.c" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Export"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, path);
	ui.focus(r.input);

	let input_node = r.input;
	for (ek, code, label) in EXPORT_KINDS {
		let is_on = ek == kind;
		let btn = ui!(ui, r.kinds =>
			<button class="btn sm da-modal-toggle" data-kind={code} class:on={is_on}>{label}</button>
		)
		.root;
		ui.on(btn, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			let next_path = super::default_export_path(app, id, ek);
			if let Some(v) = app.stage.disasm_mut(id)
				&& let ActiveModal::ExportFile { kind, path } = &mut v.modal
			{
				*kind = ek;
				*path = next_path.clone();
				v.modal_rev = v.modal_rev.wrapping_add(1);
			}
			app.ui.set_input_value(input_node, &next_path);
			app.render();
		});
	}

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::ExportFile { path, .. } = &mut v.modal
		{
			*path = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

fn sync_export_kinds(ui: &mut Ui<Tern>, kinds: NodeId, active: ExportKind) {
	let active_code = EXPORT_KINDS
		.iter()
		.find(|(k, ..)| *k == active)
		.map_or("c", |(_, code, _)| *code);
	for child in ui.children(kinds).to_vec() {
		let on = attr_eq(ui, child, "data-kind", active_code);
		ui.toggle_class(child, "on", on);
	}
}

// ---------------------------------------------------------------------------
// 20. Load C Header (`Ctrl+F9`)
// ---------------------------------------------------------------------------

fn mount_load_header(ui: &mut Ui<Tern>, card: NodeId, id: u64, path: &str) {
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{"Load C header file"}</span>
				<span class="da-modal-kbd">{"⌃F9"}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="/path/to/types.h" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Import Header"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, path);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::LoadHeader { path } = &mut v.modal
		{
			*path = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 21. Run Script File (`Alt+F7`)
// ---------------------------------------------------------------------------

fn mount_run_script(ui: &mut Ui<Tern>, card: NodeId, id: u64, path: &str) {
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{"Run script file"}</span>
				<span class="da-modal-kbd">{"⌥F7"}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="/path/to/script.py" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Run Script"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, path);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::RunScript { path } = &mut v.modal
		{
			*path = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 22. Bookmark Note (`Alt+M`)
// ---------------------------------------------------------------------------

fn mount_bookmark_note(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	note: &str,
) {
	let title = format!("Bookmark · {}", view.fmt_ea(ea));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-kbd">{"⌥M"}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in" placeholder="Bookmark description…" autocomplete="off"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Save Bookmark"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, note);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::BookmarkNote { note, .. } = &mut v.modal
		{
			*note = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 23. Jump to Bookmark (`Ctrl+M`)
// ---------------------------------------------------------------------------

fn mount_jump_bookmark(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	block: &DisasmBlock,
	id: u64,
	query: &str,
	selected: usize,
) {
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{"Jump to bookmark"}</span>
				<span class="da-modal-kbd">{"⌃M"}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in" placeholder="Filter bookmarks by description or address…" autocomplete="off" spellcheck="false"/>
			</div>
			<div ref=list class="da-modal-list" data-slot="list"/>
		</div>
	);

	ui.set_input_value(r.input, query);
	ui.focus(r.input);
	fill_bookmark_list(ui, r.list, view, block, id, query, selected);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let q = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::JumpBookmark { query, selected } = &mut v.modal
		{
			*query = q;
			*selected = 0;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	});
}

fn filtered_bookmarks(view: &DisasmView, block: &DisasmBlock, query: &str) -> Vec<Bookmark> {
	let ql = query.trim().to_ascii_lowercase();
	let mut out: Vec<(u32, Bookmark)> = block
		.bookmarks
		.iter()
		.filter_map(|m| {
			let label = if m.note.is_empty() {
				view.fmt_ea(m.ea)
			} else {
				m.note.clone()
			};
			match_score(&ql, &label, Some(m.ea)).map(|s| (s, m.clone()))
		})
		.collect();
	out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.ea.cmp(&b.1.ea)));
	out.into_iter().map(|(_, m)| m).collect()
}

fn fill_bookmark_list(
	ui: &mut Ui<Tern>,
	list: NodeId,
	view: &DisasmView,
	block: &DisasmBlock,
	id: u64,
	query: &str,
	selected: usize,
) {
	ui.set_attr(list, "data-side-rev", view.sidebar.rev.to_string());
	ui.clear_children(list);
	let items = filtered_bookmarks(view, block, query);
	if items.is_empty() {
		let msg = if block.bookmarks.is_empty() {
			"No bookmarks saved (press Alt+M to mark an address)"
		} else {
			"No matching bookmarks"
		};
		ui!(ui, list => <div class="da-modal-empty">{msg}</div>);
		return;
	}
	let sel = selected.min(items.len().saturating_sub(1));
	for (idx, mark) in items.into_iter().enumerate() {
		let is_sel = idx == sel;
		let ea_str = view.fmt_ea(mark.ea);
		let label = if mark.note.is_empty() {
			view.symbol_at(mark.ea).unwrap_or_else(|| ea_str.clone())
		} else {
			mark.note
		};
		let row = ui!(ui, list =>
			<div class="da-modal-row" class:on={is_sel}>
				<span class="da-modal-tag">{"Mark"}</span>
				<span class="da-modal-row-lbl">{label}</span>
				<span class="da-modal-row-ea mono">{ea_str}</span>
			</div>
		)
		.root;
		let ea = mark.ea;
		ui.on(row, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			super::jump_to(app, id, ea);
			super::close_modal(app, id);
		});
	}
}

// ---------------------------------------------------------------------------
// 24. Set Local Variable Type (`Y` in Pseudocode)
// ---------------------------------------------------------------------------

fn mount_set_lvar_type(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	func_ea: u64,
	name: &str,
	decl: &str,
) {
	let title = format!("Set variable type · {name}");
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-sub mono">{view.fmt_ea(func_ea)}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="uint64_t, const char *, struct Foo *…" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Apply"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, decl);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::SetLvarType { decl, .. } = &mut v.modal
		{
			*decl = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 25. Set Local Variable Comment
// ---------------------------------------------------------------------------

fn mount_set_lvar_comment(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	func_ea: u64,
	name: &str,
	text: &str,
) {
	let title = format!("Variable comment · {name}");
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-sub mono">{view.fmt_ea(func_ea)}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in" placeholder="Comment text (leave empty to clear)…" autocomplete="off"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Save"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, text);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::SetLvarComment { text, .. } = &mut v.modal
		{
			*text = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 26. Rename Stack Variable
// ---------------------------------------------------------------------------

fn mount_rename_stack_var(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	func_ea: u64,
	offset: i64,
	name: &str,
) {
	let title = format!("Rename stack variable · {}", fmt_signed_hex(offset));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-sub mono">{view.fmt_ea(func_ea)}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="New stack variable name…" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Rename"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, name);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::RenameStackVar { name, .. } = &mut v.modal
		{
			*name = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 27. Set Stack Variable Type
// ---------------------------------------------------------------------------

fn mount_set_stack_var_type(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	func_ea: u64,
	offset: i64,
	decl: &str,
) {
	let title = format!("Set stack variable type · {}", fmt_signed_hex(offset));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-sub mono">{view.fmt_ea(func_ea)}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="char[32], uint64_t, struct Header…" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Apply"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, decl);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::SetStackVarType { decl, .. } = &mut v.modal
		{
			*decl = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 28. Rename Register (`V`)
// ---------------------------------------------------------------------------

fn mount_rename_register(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	func_ea: u64,
	reg: &str,
	name: &str,
) {
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{"Rename register"}</span>
				<span class="da-modal-sub mono">{view.fmt_ea(func_ea)}</span>
				<span class="da-modal-kbd">{"V"}</span>
			</div>
			<div class="da-modal-field row">
				<span class="da-modal-lbl">{"Register"}</span>
				<input ref=reg_in class="da-modal-in mono" placeholder="rax, rbx, x0…" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-field row">
				<span class="da-modal-lbl">{"Alias"}</span>
				<input ref=name_in class="da-modal-in mono" placeholder="Alias name (leave empty to clear)…" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Rename"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.reg_in, reg);
	ui.set_input_value(r.name_in, name);
	if reg.trim().is_empty() {
		ui.focus(r.reg_in);
	} else {
		ui.focus(r.name_in);
	}

	ui.on(r.reg_in, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::RenameRegister { reg, .. } = &mut v.modal
		{
			*reg = val;
		}
	});
	ui.on(r.name_in, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::RenameRegister { name, .. } = &mut v.modal
		{
			*name = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 29. Set SP Delta (`Alt+K`)
// ---------------------------------------------------------------------------

fn mount_set_sp_delta(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	func_ea: u64,
	ea: u64,
	delta_str: &str,
) {
	let title = format!("Change SP delta · {}", view.fmt_ea(ea));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-sub mono">{view.fmt_ea(func_ea)}</span>
				<span class="da-modal-kbd">{"⌥K"}</span>
			</div>
			<div class="da-modal-field row">
				<span class="da-modal-lbl">{"Delta"}</span>
				<input ref=input class="da-modal-in mono" placeholder="-0x20, 0x10, or decimal bytes" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Apply"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, delta_str);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::SetSpDelta { delta_str, .. } = &mut v.modal
		{
			*delta_str = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// 30. Force Call Type
// ---------------------------------------------------------------------------

fn mount_force_call_type(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	func_ea: u64,
	call_ea: u64,
	decl: &str,
) {
	let title = format!("Force call type · {}", view.fmt_ea(call_ea));
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<span class="da-modal-sub mono">{view.fmt_ea(func_ea)}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="int __fastcall(const char *, size_t) — leave empty to clear" autocomplete="off" spellcheck="false"/>
			</div>
			<div class="da-modal-foot">
				<button ref=cancel class="btn sm quiet">{"Cancel"}</button>
				<button ref=apply class="btn sm accent">{"Apply"}</button>
			</div>
		</div>
	);

	ui.set_input_value(r.input, decl);
	ui.focus(r.input);

	ui.on(r.input, EventKind::Input, move |app: &mut Tern, ev: &mut Event| {
		let val = app.ui.input_value(ev.target).to_owned();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::ForceCallType { decl, .. } = &mut v.modal
		{
			*decl = val;
		}
	});
	ui.on(r.cancel, EventKind::Click, move |app: &mut Tern, _| super::close_modal(app, id));
	ui.on(r.apply, EventKind::Click, move |app: &mut Tern, _| submit_active(app, id));
}

// ---------------------------------------------------------------------------
// Keyboard selection & submission helpers
// ---------------------------------------------------------------------------

fn move_selection(app: &mut Tern, id: u64, delta: isize) -> bool {
	let block = app.session.pane(id).and_then(Pane::disasm).cloned();
	let Some(view) = app.stage.disasm_mut(id) else {
		return false;
	};
	let count = match &view.modal {
		ActiveModal::Jump { query, .. } => block
			.as_ref()
			.map_or(0, |b| jump_candidates(view, b, query).len()),
		ActiveModal::Xrefs { ea, show_from, filter, .. } => {
			filtered_xrefs(view, *ea, *show_from, filter).len()
		},
		ActiveModal::Search { hits, .. } => hits.len(),
		ActiveModal::StructOffset { query, .. } | ActiveModal::DeclareStruct { query, .. } => {
			filtered_struct_types(view, query).len()
		},
		ActiveModal::EnumPicker { query, .. } => filtered_enum_types(view, query).len(),
		ActiveModal::MapLvar { src_name, .. } => map_lvar_candidates(view, src_name).len(),
		ActiveModal::JumpBookmark { query, .. } => block
			.as_ref()
			.map_or(0, |b| filtered_bookmarks(view, b, query).len()),
		_ => return false,
	};
	if count == 0 {
		return true;
	}
	match &mut view.modal {
		ActiveModal::Jump { selected, .. }
		| ActiveModal::Xrefs { selected, .. }
		| ActiveModal::Search { selected, .. }
		| ActiveModal::StructOffset { selected, .. }
		| ActiveModal::DeclareStruct { selected, .. }
		| ActiveModal::EnumPicker { selected, .. }
		| ActiveModal::MapLvar { selected, .. }
		| ActiveModal::JumpBookmark { selected, .. } => {
			let cur = *selected as isize;
			let max = (count - 1) as isize;
			*selected = (cur + delta).clamp(0, max) as usize;
			view.modal_rev = view.modal_rev.wrapping_add(1);
		},
		_ => return false,
	}
	app.render();
	true
}

fn submit_active(app: &mut Tern, id: u64) {
	let modal = match app.stage.disasm(id) {
		Some(v) => v.modal.clone(),
		None => return,
	};
	match modal {
		ActiveModal::None => {},
		ActiveModal::Jump { query, selected } => {
			let target = app.stage.disasm(id).and_then(|view| {
				let block = app.session.pane(id).and_then(Pane::disasm)?;
				let items = jump_candidates(view, block, &query);
				items
					.get(selected)
					.or_else(|| items.first())
					.map(|i| i.ea)
					.or_else(|| parse_file_offset(&query).map(|o| file_offset_to_ea(view, o)))
					.or_else(|| parse_hex_ea(&query))
					.or_else(|| eval_jump_expr(view, &query))
			});
			if let Some(ea) = target {
				super::jump_to(app, id, ea);
				super::close_modal(app, id);
			} else {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"Address or symbol not found",
					"",
				);
			}
		},
		ActiveModal::Xrefs { ea, show_from, filter, selected } => {
			let target = app.stage.disasm(id).and_then(|view| {
				let entries = filtered_xrefs(view, ea, show_from, &filter);
				entries
					.get(selected)
					.or_else(|| entries.first())
					.map(|e| e.ea)
			});
			if let Some(dst) = target {
				super::jump_to(app, id, dst);
				super::close_modal(app, id);
			}
		},
		ActiveModal::Rename { target, lvar_func, old_name, value } => {
			let name = value.trim().to_owned();
			if !name.is_empty() {
				let op = if let Some(func_ea) = lvar_func {
					DisasmOp::RenameLvar { func_ea, old_name, new_name: name }
				} else {
					DisasmOp::Rename { target, name }
				};
				super::submit_op(app, id, op, PendingKind::Mutation);
			}
			super::close_modal(app, id);
		},
		ActiveModal::SetType { target, is_local_type, value } => {
			let decl = value.trim().to_owned();
			if !decl.is_empty() {
				let op = if is_local_type {
					DisasmOp::UpsertType { decl }
				} else {
					DisasmOp::SetType { target, decl }
				};
				super::submit_op(app, id, op, PendingKind::Mutation);
			}
			super::close_modal(app, id);
		},
		ActiveModal::Comment { ea, repeatable, kind, value } => {
			super::submit_op(
				app,
				id,
				DisasmOp::Comment { ea, text: value, repeatable, kind },
				PendingKind::Mutation,
			);
			super::close_modal(app, id);
		},
		ActiveModal::Search { hits, selected, .. } => {
			if let Some(hit) = hits.get(selected).or_else(|| hits.first()) {
				let ea = hit.ea;
				super::jump_to(app, id, ea);
				super::close_modal(app, id);
			} else {
				execute_search(app, id);
			}
		},
		ActiveModal::PatchBytes { ea, hex_input } => match parse_hex_bytes(&hex_input) {
			Ok(bytes) if !bytes.is_empty() => {
				super::submit_op(app, id, DisasmOp::PatchBytes { ea, bytes }, PendingKind::Mutation);
				super::close_modal(app, id);
			},
			Ok(_) => {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"Enter at least one hex byte",
					"",
				);
			},
			Err(msg) => {
				stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, msg, "");
			},
		},
		ActiveModal::Calculator { expr } => {
			run_calculator_eval(app, id, expr);
		},
		ActiveModal::StructOffset { ea, op_index, query, selected, delta } => {
			let chosen = app.stage.disasm(id).and_then(|v| {
				let items = filtered_struct_types(v, &query);
				items
					.get(selected)
					.or_else(|| items.first())
					.map(|t| t.name.clone())
			});
			if let Some(name) = chosen {
				super::submit_op(
					app,
					id,
					DisasmOp::SetOperandReprEx {
						ea,
						op_index,
						repr: OperandRepr::StructOffset,
						target: Some(name),
						delta: Some(delta),
					},
					PendingKind::Mutation,
				);
				super::close_modal(app, id);
			} else {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"No matching struct type selected",
					"",
				);
			}
		},
		ActiveModal::DeclareStruct { ea, query, selected } => {
			let chosen = app.stage.disasm(id).and_then(|v| {
				let items = filtered_struct_types(v, &query);
				items
					.get(selected)
					.or_else(|| items.first())
					.map(|t| t.name.clone())
			});
			if let Some(name) = chosen {
				super::submit_op(
					app,
					id,
					DisasmOp::MakeDataEx {
						ea,
						kind: DataKind::Struct,
						struct_name: Some(name),
						count: None,
					},
					PendingKind::Mutation,
				);
				super::close_modal(app, id);
			} else {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"No matching struct type selected",
					"",
				);
			}
		},
		ActiveModal::EnumPicker { ea, op_index, query, selected } => {
			let chosen = app.stage.disasm(id).and_then(|v| {
				let items = filtered_enum_types(v, &query);
				items
					.get(selected)
					.or_else(|| items.first())
					.map(|t| t.name.clone())
			});
			if let Some(name) = chosen {
				super::submit_op(
					app,
					id,
					DisasmOp::SetOperandReprEx {
						ea,
						op_index,
						repr: OperandRepr::Enum,
						target: Some(name),
						delta: None,
					},
					PendingKind::Mutation,
				);
				super::close_modal(app, id);
			} else {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"No matching enum type selected",
					"",
				);
			}
		},
		ActiveModal::EditFunction { ea, start_hex, end_hex, noreturn, library, thunk } => {
			let start_ea = if start_hex.trim().is_empty() {
				None
			} else if let Some(v) = parse_hex_ea(&start_hex) {
				Some(v)
			} else {
				stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, "Invalid start EA", "");
				return;
			};
			let end_ea = if end_hex.trim().is_empty() {
				None
			} else if let Some(v) = parse_hex_ea(&end_hex) {
				Some(v)
			} else {
				stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, "Invalid end EA", "");
				return;
			};
			super::submit_op(
				app,
				id,
				DisasmOp::EditFunction {
					ea,
					start_ea,
					end_ea,
					noreturn: Some(noreturn),
					library: Some(library),
					thunk: Some(thunk),
					color: None,
				},
				PendingKind::Mutation,
			);
			super::close_modal(app, id);
		},
		ActiveModal::EditSegment { ea, name, class, perms } => {
			let name = non_empty_trimmed(&name);
			let class = non_empty_trimmed(&class);
			let perms = non_empty_trimmed(&perms);
			if name.is_some() || class.is_some() || perms.is_some() {
				super::submit_op(
					app,
					id,
					DisasmOp::EditSegment { ea, name, class, perms },
					PendingKind::Mutation,
				);
			}
			super::close_modal(app, id);
		},
		ActiveModal::RebaseProgram { delta_hex } => {
			if let Some(delta) = parse_signed_i64(&delta_hex) {
				super::submit_op(app, id, DisasmOp::RebaseProgram { delta }, PendingKind::Mutation);
				super::close_modal(app, id);
			} else {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"Invalid rebase delta",
					"Use signed hex (e.g. +0x10000, -0x400000) or decimal",
				);
			}
		},
		ActiveModal::Assemble { ea, text } => {
			let insn = text.trim().to_owned();
			if insn.is_empty() {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"Enter an assembly instruction",
					"",
				);
				return;
			}
			super::submit_op(
				app,
				id,
				DisasmOp::Assemble { ea, text: insn, patch: true },
				PendingKind::Assemble { ea, patch: true },
			);
			super::close_modal(app, id);
		},
		ActiveModal::MakeArray { ea, count_str } => match parse_u32_count(&count_str) {
			Some(count) if count > 0 => {
				super::submit_op(app, id, DisasmOp::MakeArray { ea, count }, PendingKind::Mutation);
				super::close_modal(app, id);
			},
			_ => {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"Enter a positive element count",
					"",
				);
			},
		},
		ActiveModal::MapLvar { func_ea, src_name, selected } => {
			let dst = app.stage.disasm(id).and_then(|v| {
				let vars = map_lvar_candidates(v, &src_name);
				vars
					.get(selected)
					.or_else(|| vars.first())
					.map(|lv| lv.name.clone())
			});
			if let Some(dst_name) = dst {
				super::submit_op(
					app,
					id,
					DisasmOp::MapLvar { func_ea, src_name, dst_name },
					PendingKind::Mutation,
				);
				super::close_modal(app, id);
			} else {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"No destination variable available",
					"",
				);
			}
		},
		ActiveModal::ManualOperand { ea, op_index, text } => {
			super::submit_op(
				app,
				id,
				DisasmOp::SetOperandReprEx {
					ea,
					op_index,
					repr: OperandRepr::Manual,
					target: Some(text.trim().to_owned()),
					delta: None,
				},
				PendingKind::Mutation,
			);
			super::close_modal(app, id);
		},
		ActiveModal::ExportFile { kind, path } => {
			let p = path.trim().to_owned();
			if p.is_empty() {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"Enter an output file path",
					"",
				);
				return;
			}
			let func_ea = if kind == ExportKind::C {
				app.stage.disasm(id).and_then(|v| v.current_func_ea)
			} else {
				None
			};
			super::submit_op(
				app,
				id,
				DisasmOp::ExportFile { kind, path: p, func_ea },
				PendingKind::Export { kind },
			);
			super::close_modal(app, id);
		},
		ActiveModal::LoadHeader { path } => {
			let p = path.trim().to_owned();
			if p.is_empty() {
				stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, "Enter a C header path", "");
				return;
			}
			super::submit_op(app, id, DisasmOp::LoadHeader { path: p }, PendingKind::Mutation);
			super::close_modal(app, id);
		},
		ActiveModal::RunScript { path } => {
			let p = path.trim().to_owned();
			if p.is_empty() {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"Enter a script file path",
					"",
				);
				return;
			}
			super::submit_op(
				app,
				id,
				DisasmOp::RunScriptFile { path: p.clone() },
				PendingKind::ScriptFile { path: p },
			);
			super::close_modal(app, id);
		},
		ActiveModal::BookmarkNote { ea, note } => {
			let fallback = app
				.stage
				.disasm(id)
				.and_then(|v| v.symbol_at(ea).or_else(|| Some(v.fmt_ea(ea))))
				.unwrap_or_else(|| format!("0x{ea:x}"));
			let label = if note.trim().is_empty() {
				fallback
			} else {
				note.trim().to_owned()
			};
			if let Some(pane) = app.session.pane_mut(id)
				&& let Some(b) = pane.disasm_mut()
			{
				if let Some(existing) = b.bookmarks.iter_mut().find(|m| m.ea == ea) {
					existing.note = label;
				} else {
					b.bookmarks.push(Bookmark { ea, note: label });
				}
			}
			if let Some(v) = app.stage.disasm_mut(id) {
				v.sidebar.rev = v.sidebar.rev.wrapping_add(1);
			}
			stencil_kit::toast_level(
				&mut app.ui,
				ToastLevel::Info,
				&format!("Saved bookmark at 0x{ea:x}"),
				"",
			);
			super::close_modal(app, id);
		},
		ActiveModal::JumpBookmark { query, selected } => {
			let target = app.stage.disasm(id).and_then(|view| {
				let block = app.session.pane(id).and_then(Pane::disasm)?;
				let items = filtered_bookmarks(view, block, &query);
				items.get(selected).or_else(|| items.first()).map(|m| m.ea)
			});
			if let Some(ea) = target {
				super::jump_to(app, id, ea);
				super::close_modal(app, id);
			}
		},
		ActiveModal::SetLvarType { func_ea, name, decl } => {
			let d = decl.trim().to_owned();
			if !d.is_empty() {
				super::submit_op(
					app,
					id,
					DisasmOp::SetLvarType { func_ea, name, decl: d },
					PendingKind::Mutation,
				);
			}
			super::close_modal(app, id);
		},
		ActiveModal::SetLvarComment { func_ea, name, text } => {
			super::submit_op(
				app,
				id,
				DisasmOp::SetLvarComment { func_ea, name, text },
				PendingKind::Mutation,
			);
			super::close_modal(app, id);
		},
		ActiveModal::RenameStackVar { func_ea, offset, name } => {
			let n = name.trim().to_owned();
			if !n.is_empty() {
				super::submit_op(
					app,
					id,
					DisasmOp::RenameStackVar { func_ea, offset, name: n },
					PendingKind::Mutation,
				);
			}
			super::close_modal(app, id);
		},
		ActiveModal::SetStackVarType { func_ea, offset, decl } => {
			let d = decl.trim().to_owned();
			if !d.is_empty() {
				super::submit_op(
					app,
					id,
					DisasmOp::SetStackVarType { func_ea, offset, decl: d },
					PendingKind::Mutation,
				);
			}
			super::close_modal(app, id);
		},
		ActiveModal::RenameRegister { func_ea, reg, name } => {
			let r = reg.trim().to_owned();
			if r.is_empty() {
				stencil_kit::toast_level(&mut app.ui, ToastLevel::Error, "Enter a register name", "");
				return;
			}
			super::submit_op(
				app,
				id,
				DisasmOp::RenameRegister {
					func_ea,
					reg: r,
					name: name.trim().to_owned(),
					comment: None,
				},
				PendingKind::Mutation,
			);
			super::close_modal(app, id);
		},
		ActiveModal::SetSpDelta { func_ea, ea, delta_str } => {
			if let Some(delta) = parse_signed_i64(&delta_str) {
				super::submit_op(
					app,
					id,
					DisasmOp::SetSpDelta { func_ea, ea, delta },
					PendingKind::Mutation,
				);
				super::close_modal(app, id);
			} else {
				stencil_kit::toast_level(
					&mut app.ui,
					ToastLevel::Error,
					"Invalid SP delta",
					"Use signed hex (e.g. -0x20) or decimal",
				);
			}
		},
		ActiveModal::ForceCallType { func_ea, call_ea, decl } => {
			let opt = non_empty_trimmed(&decl);
			super::submit_op(
				app,
				id,
				DisasmOp::ForceCallType { func_ea, call_ea, decl: opt },
				PendingKind::Mutation,
			);
			super::close_modal(app, id);
		},
	}
}

// ---------------------------------------------------------------------------
// Parsing, expression evaluation & fuzzy matching helpers
// ---------------------------------------------------------------------------

/// Evaluates an expression locally using `static_eval_expr` and known backend
/// symbols when the backend worker is unavailable or for instant Jump preview.
fn eval_expr_static(view: &DisasmView, expr: &str) -> EvalExprResult {
	let cur = (view.cursor_ea != 0).then_some(view.cursor_ea);
	if let Some(snap) = &view.static_snap {
		let res = static_eval_expr(snap, expr, cur);
		if res.ok {
			return res;
		}
	} else {
		let empty = StaticSnapshot::default();
		let res = static_eval_expr(&empty, expr, cur);
		if res.ok {
			return res;
		}
	}
	if let Some(val) = resolve_symbol_offset(view, expr) {
		return EvalExprResult {
			expr:   expr.to_owned(),
			ok:     true,
			value:  Some(val),
			signed: Some(val as i64),
			hex:    format!("0x{val:x}"),
			dec:    val.to_string(),
			bin:    format!("0b{val:b}"),
			oct:    format!("0o{val:o}"),
			ascii:  format_u64_ascii(val),
			symbol: view.symbol_at(val),
			error:  None,
		};
	}
	let empty = StaticSnapshot::default();
	static_eval_expr(view.static_snap.as_ref().unwrap_or(&empty), expr, cur)
}

/// Evaluates an arithmetic or symbol+offset expression for Jump Anywhere (`G`).
fn eval_jump_expr(view: &DisasmView, raw: &str) -> Option<u64> {
	let q = raw.trim();
	if q.is_empty() {
		return None;
	}
	let looks_like_expr = q.bytes().any(|b| {
		matches!(
			b,
			b'+'
				| b'-'
				| b'*'
				| b'/'
				| b'%'
				| b'<'
				| b'>'
				| b'&'
				| b'|'
				| b'^'
				| b'~'
				| b'('
				| b')'
				| b'$'
		)
	}) || matches!(
		q.to_ascii_lowercase().as_str(),
		"here" | "base" | "imagebase" | "entry" | "min_ea" | "max_ea"
	);
	if !looks_like_expr {
		return None;
	}
	let res = eval_expr_static(view, q);
	if res.ok { res.value } else { None }
}

/// Resolves `<symbol> + <offset>` or `<symbol> - <offset>` using loaded backend
/// tables (`names`, `functions`, `exports`, `imports`, `segments`).
fn resolve_symbol_offset(view: &DisasmView, raw: &str) -> Option<u64> {
	let q = raw.trim();
	let (lhs, op, rhs) = if let Some((l, r)) = q.rsplit_once('+') {
		(l.trim(), 1i64, r.trim())
	} else if let Some((l, r)) = q.rsplit_once('-') {
		if l.trim().is_empty() {
			return None;
		}
		(l.trim(), -1i64, r.trim())
	} else {
		return None;
	};
	let base = lookup_symbol_ea(view, lhs)?;
	let off = parse_u64_lit(rhs)?;
	if op >= 0 {
		Some(base.wrapping_add(off))
	} else {
		Some(base.wrapping_sub(off))
	}
}

fn lookup_symbol_ea(view: &DisasmView, sym: &str) -> Option<u64> {
	if let Some(ea) = parse_u64_lit(sym) {
		return Some(ea);
	}
	if matches!(sym, "$" | "." | "here") {
		return (view.cursor_ea != 0).then_some(view.cursor_ea);
	}
	if let Some(f) = view
		.sidebar
		.functions
		.iter()
		.find(|f| f.name == sym || f.demangled.as_deref() == Some(sym))
	{
		return Some(f.ea);
	}
	if let Some(n) = view
		.names
		.items
		.iter()
		.find(|n| n.name == sym || n.demangled.as_deref() == Some(sym))
	{
		return Some(n.ea);
	}
	if let Some(e) = view.sidebar.exports.iter().find(|e| e.name == sym) {
		return Some(e.ea);
	}
	if let Some(i) = view.sidebar.imports.iter().find(|i| i.name == sym) {
		return Some(i.ea);
	}
	if let Some(s) = view.sidebar.segments.iter().find(|s| s.name == sym) {
		return Some(s.start_ea);
	}
	None
}

fn format_u64_ascii(val: u64) -> String {
	if val == 0 {
		return String::new();
	}
	let bytes = val.to_le_bytes();
	let len = bytes
		.iter()
		.rposition(|&b| b != 0)
		.map_or(0, |last| last + 1);
	bytes[..len]
		.iter()
		.map(|&b| {
			if (0x20..=0x7e).contains(&b) {
				char::from(b)
			} else {
				'.'
			}
		})
		.collect()
}

fn non_empty_trimmed(raw: &str) -> Option<String> {
	let t = raw.trim();
	(!t.is_empty()).then(|| t.to_owned())
}

fn truncate_str(s: &str, max_chars: usize) -> String {
	let clean: String = s
		.chars()
		.map(|c| match c {
			'\n' | '\r' | '\t' => ' ',
			other => other,
		})
		.collect();
	if clean.chars().count() <= max_chars {
		clean
	} else {
		let mut out: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
		out.push('…');
		out
	}
}

fn fmt_signed_hex(v: i64) -> String {
	if v < 0 {
		format!("-0x{:x}", v.unsigned_abs())
	} else {
		format!("+0x{v:x}")
	}
}

/// Parses an unsigned integer literal (`0x10`, `10h`, `0b1010`, `0o77`, or
/// decimal `42`).
fn parse_u64_lit(raw: &str) -> Option<u64> {
	let s = raw.trim();
	if s.is_empty() {
		return None;
	}
	if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
		u64::from_str_radix(hex, 16).ok()
	} else if let Some(bin) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B")) {
		u64::from_str_radix(bin, 2).ok()
	} else if let Some(oct) = s.strip_prefix("0o").or_else(|| s.strip_prefix("0O")) {
		u64::from_str_radix(oct, 8).ok()
	} else if let Some(hex) = s.strip_suffix('h').or_else(|| s.strip_suffix('H')) {
		u64::from_str_radix(hex, 16).ok()
	} else {
		s.parse::<u64>().ok()
	}
}

/// Parses a signed 64-bit integer (`+0x100`, `-0x20`, `-16`, `4096`).
fn parse_signed_i64(raw: &str) -> Option<i64> {
	let s = raw.trim();
	if s.is_empty() {
		return None;
	}
	let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
		(true, r.trim())
	} else if let Some(r) = s.strip_prefix('+') {
		(false, r.trim())
	} else {
		(false, s)
	};
	let mag = parse_u64_lit(rest)?;
	if neg {
		if mag == (i64::MAX as u64) + 1 {
			Some(i64::MIN)
		} else {
			i64::try_from(mag).ok().map(|v| -v)
		}
	} else {
		i64::try_from(mag).ok()
	}
}

/// Parses an element count as `u32` (decimal or `0x` hex).
fn parse_u32_count(raw: &str) -> Option<u32> {
	parse_u64_lit(raw).and_then(|v| u32::try_from(v).ok())
}

/// Parses a hex address (`0x401000`, `401000`, `401000h`).
fn parse_hex_ea(raw: &str) -> Option<u64> {
	let s = raw.trim();
	if s.is_empty() {
		return None;
	}
	let body = s
		.strip_prefix("0x")
		.or_else(|| s.strip_prefix("0X"))
		.or_else(|| s.strip_suffix('h'))
		.or_else(|| s.strip_suffix('H'))
		.unwrap_or(s);
	if body.is_empty() || body.len() > 16 || !body.bytes().all(|b| b.is_ascii_hexdigit()) {
		return None;
	}
	u64::from_str_radix(body, 16).ok()
}

/// Parses a file offset (`off:0x100`, `off:256`, `offset:0x100`).
fn parse_file_offset(raw: &str) -> Option<u64> {
	let s = raw.trim();
	let rest = s
		.strip_prefix("off:")
		.or_else(|| s.strip_prefix("OFF:"))
		.or_else(|| s.strip_prefix("offset:"))
		.or_else(|| s.strip_prefix("OFFSET:"))?
		.trim();
	parse_u64_lit(rest)
}

/// Translates a file offset into a virtual effective address using segment
/// maps.
fn file_offset_to_ea(view: &DisasmView, off: u64) -> u64 {
	let segs = if !view.sidebar.segments.is_empty() {
		&view.sidebar.segments
	} else {
		&view.nav_band.segments
	};
	for seg in segs {
		if let Some(foff) = seg.file_offset {
			let len = seg.end_ea.saturating_sub(seg.start_ea);
			if off >= foff && off < foff.saturating_add(len) {
				return seg.start_ea.saturating_add(off - foff);
			}
		}
	}
	view.meta.base_ea.saturating_add(off)
}

/// Case-insensitive fuzzy/substring scorer for Jump Anywhere candidates.
fn match_score(query_lower: &str, candidate: &str, ea: Option<u64>) -> Option<u32> {
	if query_lower.is_empty() {
		return Some(100);
	}
	let cl = candidate.to_ascii_lowercase();
	if cl == query_lower {
		return Some(1000);
	}
	if cl.starts_with(query_lower) {
		return Some(800u32.saturating_sub(cl.len().min(200) as u32));
	}
	if let Some(pos) = cl.find(query_lower) {
		return Some(500u32.saturating_sub(pos.min(200) as u32));
	}
	if let Some(addr) = ea {
		let hex = format!("{addr:x}");
		if hex.contains(query_lower.trim_start_matches("0x")) {
			return Some(350);
		}
	}
	// Subsequence match.
	let mut q_chars = query_lower.chars().peekable();
	let mut matched = 0u32;
	for ch in cl.chars() {
		if q_chars.peek() == Some(&ch) {
			q_chars.next();
			matched += 1;
		}
	}
	if q_chars.peek().is_none() && matched > 0 {
		Some(200u32.saturating_sub(cl.len().min(150) as u32))
	} else {
		None
	}
}

/// Parses a hex byte string like `"90 90 90"`, `"0x90, 0xeb"`, or `"9090eb02"`.
fn parse_hex_bytes(input: &str) -> Result<Vec<u8>, &'static str> {
	let trimmed = input.trim();
	if trimmed.is_empty() {
		return Ok(Vec::new());
	}
	let mut nibbles = String::with_capacity(trimmed.len());
	let mut chars = trimmed.chars().peekable();
	while let Some(c) = chars.next() {
		if c.is_ascii_whitespace() || c == ',' || c == ';' {
			continue;
		}
		if c == '0' && matches!(chars.peek(), Some('x' | 'X')) {
			chars.next();
			continue;
		}
		if c == '\\' && matches!(chars.peek(), Some('x' | 'X')) {
			chars.next();
			continue;
		}
		if c.is_ascii_hexdigit() {
			nibbles.push(c);
		} else {
			return Err("Invalid hex character in byte sequence");
		}
	}
	if nibbles.len() % 2 != 0 {
		return Err("Odd number of hex digits");
	}
	let mut out = Vec::with_capacity(nibbles.len() / 2);
	for pair in nibbles.as_bytes().chunks_exact(2) {
		let hi = hex_val(pair[0]).ok_or("Invalid hex digit")?;
		let lo = hex_val(pair[1]).ok_or("Invalid hex digit")?;
		out.push((hi << 4) | lo);
	}
	Ok(out)
}

const fn hex_val(b: u8) -> Option<u8> {
	match b {
		b'0'..=b'9' => Some(b - b'0'),
		b'a'..=b'f' => Some(b - b'a' + 10),
		b'A'..=b'F' => Some(b - b'A' + 10),
		_ => None,
	}
}

fn patch_preview_text(input: &str) -> (String, bool) {
	if input.trim().is_empty() {
		return (String::from("Enter space-separated hex bytes (e.g. 90 90 90)"), false);
	}
	match parse_hex_bytes(input) {
		Ok(bytes) => {
			let hex: Vec<String> = bytes.iter().take(16).map(|b| format!("{b:02x}")).collect();
			let tail = if bytes.len() > 16 { " …" } else { "" };
			let noun = if bytes.len() == 1 { "byte" } else { "bytes" };
			(format!("{} {noun}: {}{tail}", bytes.len(), hex.join(" ")), false)
		},
		Err(err) => (err.to_owned(), true),
	}
}
