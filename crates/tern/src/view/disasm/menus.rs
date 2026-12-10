//! IDA Pro-grade right-click context menus for Tern's `DisasmBlock`.
//!
//! Exposes contextual menus for every interactive surface inside a disassembler
//! block: linear/graph disassembly rows, decompiled pseudocode lines, hex dump
//! bytes, navigator sidebar lists (functions, strings, local types, symbols,
//! bookmarks), and the address-space navigation band.

use stencil_disasm::{DisasmOp, OperandRepr, SearchKind, TokenKind};
use stencil_kit::{MenuItem, ToastLevel};
use stencil_tern_icons::Icon;

use super::{ActiveModal, PendingKind};
use crate::{
	session::{
		Pane,
		disasm::{DrawerTab, PrimaryMode, SplitCompanion},
	},
	view::{Tern, menus as view_menus},
};

/// Copies `text` to the system clipboard and displays a confirmation toast.
pub fn copy_text(app: &mut Tern, text: &str, label: &str) {
	if text.is_empty() {
		return;
	}
	app.ui.copy(text.to_owned());
	let preview = truncate_preview(text, 48);
	stencil_kit::toast_level(&mut app.ui, ToastLevel::Info, &format!("Copied {label}"), &preview);
}

/// Opens the right-click context menu for a Linear or CFG Graph disassembly row
/// at effective address `ea`.
pub fn disasm_row(
	app: &mut Tern,
	id: u64,
	x: f32,
	y: f32,
	ea: u64,
	line_text: &str,
	bytes_hex: &str,
	token_text: Option<&str>,
	token_target: Option<u64>,
	token_ident: Option<&str>,
) {
	let ea_str = fmt_ea(app, id, ea);
	let target_ea = token_target.unwrap_or(ea);
	let line_owned = line_text.to_owned();
	let bytes_owned = bytes_hex.to_owned();
	let token_owned = token_text.map(str::to_owned);
	let ident_owned = token_ident.map(str::to_owned);
	let arch = app
		.stage
		.disasm(id)
		.map(|v| v.meta.arch.clone())
		.unwrap_or_default();
	let has_highlights = app
		.stage
		.disasm(id)
		.is_some_and(|v| v.linear.highlight.is_some() || !v.linear.locked_highlights.is_empty());
	let is_ident_locked = token_ident.is_some_and(|ident| {
		app.stage
			.disasm(id)
			.is_some_and(|v| v.linear.locked_highlights.iter().any(|l| l == ident))
	});

	let mut items = Vec::with_capacity(20);

	items.push(build_disasm_copy_submenu(
		ea_str,
		line_owned,
		bytes_owned.clone(),
		token_owned.clone(),
	));

	let rename_fallback = token_target.and(token_owned);
	items.push(MenuItem::new("Rename…").lead(Icon::Pen).keys("N").on_click(
		move |app: &mut Tern| {
			open_rename_for_ea(app, id, target_ea, rename_fallback.clone());
		},
	));
	items.push(
		MenuItem::new("Set type…")
			.lead(Icon::Type)
			.keys("Y")
			.on_click(move |app: &mut Tern| {
				open_set_type_for_ea(app, id, target_ea, None);
			}),
	);

	items.push(MenuItem::separator());

	if let Some(dst) = token_target {
		let dst_str = fmt_ea(app, id, dst);
		items.push(
			MenuItem::new(format!("Jump to operand ({dst_str})"))
				.lead(Icon::ArrowRight)
				.keys("enter")
				.on_click(move |app: &mut Tern| super::jump_to(app, id, dst)),
		);
		items.push(
			MenuItem::new("Jump in split pane")
				.lead(Icon::Split)
				.on_click(move |app: &mut Tern| {
					jump_in_split_pane(app, id, dst);
				}),
		);
	}
	items.push(
		MenuItem::new("Jump in Hex view")
			.lead(Icon::Binary)
			.on_click(move |app: &mut Tern| {
				show_in_hex(app, id, ea);
			}),
	);
	items.push(
		MenuItem::new("Jump to Pseudocode")
			.lead(Icon::Code)
			.keys("tab")
			.on_click(move |app: &mut Tern| {
				open_decompile_at(app, id, ea, false);
			}),
	);
	items.push(build_jump_submenu(app, id, ea));
	items.push(build_xrefs_submenu(id, ea, target_ea));

	items.push(MenuItem::separator());

	items.push(build_convert_submenu(id, ea));
	items.push(build_operand_submenu(id, ea));
	items.push(build_comments_submenu(id, ea));
	items.push(build_patch_submenu(id, ea, &arch, bytes_owned));

	items.push(MenuItem::separator());

	if let Some(ident) = ident_owned.filter(|s| !s.is_empty()) {
		let (label, icon) = if is_ident_locked {
			("Unlock highlight", Icon::Unlock)
		} else {
			("Lock highlight", Icon::Lock)
		};
		items.push(
			MenuItem::new(label)
				.lead(icon)
				.on_click(move |app: &mut Tern| {
					super::toggle_lock_highlight(app, id, ident.clone());
				}),
		);
	}
	if has_highlights {
		items.push(
			MenuItem::new("Clear all highlights")
				.lead(Icon::X)
				.on_click(move |app: &mut Tern| clear_all_highlights(app, id)),
		);
	}

	items.push(build_search_submenu(id));
	items.push(build_view_layout_submenu(app, id, ea));

	view_menus::open_at(app, x, y, items);
}

/// Opens the right-click context menu for a Pseudocode / Decompiler line.
pub fn pseudo_line(
	app: &mut Tern,
	id: u64,
	x: f32,
	y: f32,
	ea: Option<u64>,
	token_text: Option<&str>,
	token_kind: Option<TokenKind>,
	token_target: Option<u64>,
) {
	let (func_ea, func_name, func_sig, cursor_ea, il_levels, active_il, has_func) =
		app.stage.disasm(id).map_or_else(
			|| (None, String::new(), String::new(), 0, Vec::new(), String::new(), false),
			|v| {
				let block_il = app
					.session
					.pane(id)
					.and_then(Pane::disasm)
					.and_then(|b| b.il_level.clone());
				let func = v.pseudo.func.as_ref();
				let fea = func.map(|f| f.func_ea).or(v.current_func_ea);
				let fname = func.map(|f| f.func_name.clone()).unwrap_or_default();
				let fsig = func.map(|f| f.signature.clone()).unwrap_or_default();
				let levels = v.meta.capabilities.il_levels.clone();
				let active = func
					.map(|f| f.il_level.clone())
					.filter(|s| !s.is_empty())
					.or(block_il)
					.or_else(|| levels.first().cloned())
					.unwrap_or_default();
				(fea, fname, fsig, v.cursor_ea, levels, active, func.is_some())
			},
		);

	let split_open = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.is_some_and(|b| b.split_open);

	let eff_ea = ea.or(token_target).or(func_ea).unwrap_or(cursor_ea);
	let clean_tok = token_text
		.filter(|s| !s.trim().is_empty())
		.map(str::to_owned);
	let is_lvar =
		token_kind == Some(TokenKind::Variable) && clean_tok.is_some() && func_ea.is_some();

	let rename_label = if is_lvar && let Some(tok) = clean_tok.as_deref() {
		format!("Rename variable \"{}\"…", truncate_preview(tok, 24))
	} else {
		String::from("Rename variable / symbol…")
	};

	let mut items = Vec::with_capacity(14);

	let tok_for_rename = clean_tok.clone();
	let fname_for_rename = func_name;
	items.push(
		MenuItem::new(rename_label)
			.lead(Icon::Pen)
			.keys("N")
			.on_click(move |app: &mut Tern| {
				if is_lvar && let (Some(fea), Some(var_name)) = (func_ea, tok_for_rename.as_ref()) {
					super::open_modal(app, id, ActiveModal::Rename {
						target:    var_name.clone(),
						lvar_func: Some(fea),
						old_name:  var_name.clone(),
						value:     var_name.clone(),
					});
				} else if let Some(dst) = token_target {
					open_rename_for_ea(app, id, dst, tok_for_rename.clone());
				} else if let Some(fea) = func_ea {
					let fallback = (!fname_for_rename.is_empty()).then(|| fname_for_rename.clone());
					open_rename_for_ea(app, id, fea, fallback);
				} else {
					open_rename_for_ea(app, id, eff_ea, tok_for_rename.clone());
				}
			}),
	);

	let ty_ea = token_target.or(func_ea).unwrap_or(eff_ea);
	let ty_fallback = (token_target.is_none() && !func_sig.is_empty()).then_some(func_sig);
	items.push(
		MenuItem::new("Set type…")
			.lead(Icon::Type)
			.keys("Y")
			.on_click(move |app: &mut Tern| {
				open_set_type_for_ea(app, id, ty_ea, ty_fallback.clone());
			}),
	);

	items.push(
		MenuItem::new("Edit pseudocode comment…")
			.lead(Icon::Message)
			.keys("/")
			.disabled(eff_ea == 0)
			.on_click(move |app: &mut Tern| {
				open_comment_for_ea(app, id, eff_ea, false, Some("pseudo"));
			}),
	);

	if let Some(dst) = token_target {
		let dst_str = fmt_ea(app, id, dst);
		items.push(
			MenuItem::new(format!("Jump to definition ({dst_str})"))
				.lead(Icon::ArrowRight)
				.keys("enter")
				.on_click(move |app: &mut Tern| super::jump_to(app, id, dst)),
		);
	}

	let xref_ea = token_target.or(ea).or(func_ea).unwrap_or(eff_ea);
	items.push(
		MenuItem::new("List cross-references to…")
			.lead(Icon::Link)
			.keys("X")
			.disabled(xref_ea == 0)
			.on_click(move |app: &mut Tern| super::open_xrefs_modal(app, id, xref_ea, false)),
	);

	items.push(
		MenuItem::new("Sync in Disassembly")
			.lead(Icon::Code)
			.disabled(eff_ea == 0)
			.on_click(move |app: &mut Tern| {
				sync_in_disasm(app, id, eff_ea);
			}),
	);

	items.push(MenuItem::separator());

	let mut copy_items = Vec::with_capacity(3);
	if let Some(tok) = clean_tok {
		let preview = truncate_preview(&tok, 24);
		copy_items.push(
			MenuItem::new(format!("Copy token \"{preview}\""))
				.lead(Icon::Copy)
				.on_click(move |app: &mut Tern| copy_text(app, &tok, "token")),
		);
	}
	copy_items.push(
		MenuItem::new("Copy full pseudocode")
			.lead(Icon::FileCode)
			.disabled(!has_func)
			.on_click(move |app: &mut Tern| {
				if let Some(text) = collect_full_pseudocode(app, id) {
					copy_text(app, &text, "pseudocode");
				}
			}),
	);
	let ea_str = fmt_ea(app, id, eff_ea);
	let ea_label = if eff_ea == 0 {
		String::from("Copy address")
	} else {
		format!("Copy address ({ea_str})")
	};
	copy_items.push(
		MenuItem::new(ea_label)
			.lead(Icon::Copy)
			.disabled(eff_ea == 0)
			.on_click(move |app: &mut Tern| copy_text(app, &ea_str, "address")),
	);
	items.push(MenuItem::submenu("Copy", copy_items).lead(Icon::Copy));

	if !il_levels.is_empty() {
		let target_fea = func_ea.unwrap_or(eff_ea);
		let il_items: Vec<MenuItem<Tern>> = il_levels
			.into_iter()
			.map(|level| {
				let is_on = level.eq_ignore_ascii_case(&active_il);
				let label = format_il_label(&level);
				MenuItem::new(label)
					.checked(is_on)
					.on_click(move |app: &mut Tern| {
						switch_il_level(app, id, target_fea, level.clone());
					})
			})
			.collect();
		items.push(MenuItem::submenu("IL Representation", il_items).lead(Icon::Layers));
	}

	let recompile_ea = func_ea.unwrap_or(eff_ea);
	items.push(
		MenuItem::new("Force re-decompile")
			.lead(Icon::Refresh)
			.disabled(recompile_ea == 0)
			.on_click(move |app: &mut Tern| {
				open_decompile_at(app, id, recompile_ea, true);
			}),
	);

	items.push(MenuItem::separator());

	let layout_items = vec![
		MenuItem::new("Show Pseudocode only (maximize)")
			.lead(Icon::Expand)
			.on_click(move |app: &mut Tern| super::maximize_view(app, id, PrimaryMode::Pseudo)),
		MenuItem::new("Swap split panes")
			.lead(Icon::Swap)
			.disabled(!split_open)
			.on_click(move |app: &mut Tern| super::swap_panes(app, id)),
		MenuItem::new("Close split")
			.lead(Icon::X)
			.disabled(!split_open)
			.on_click(move |app: &mut Tern| super::close_split(app, id)),
		MenuItem::new("Open Disasm beside")
			.lead(Icon::Split)
			.on_click(move |app: &mut Tern| {
				super::set_secondary_mode(app, id, PrimaryMode::Linear);
			}),
	];
	items.push(MenuItem::submenu("Layout", layout_items).lead(Icon::Columns));

	view_menus::open_at(app, x, y, items);
}

/// Opens the right-click context menu for a byte cell in the synchronized Hex
/// View.
pub fn hex_byte(app: &mut Tern, id: u64, x: f32, y: f32, ea: u64, hex_sel: &str, ascii_sel: &str) {
	let ea_str = fmt_ea(app, id, ea);
	let file_offsets = app.stage.disasm(id).is_some_and(|v| v.hex.file_offsets);
	let split_open = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.is_some_and(|b| b.split_open);

	let has_hex = !hex_sel.trim().is_empty();
	let has_ascii = !ascii_sel.is_empty();
	let hex_owned = hex_sel.to_owned();
	let ascii_owned = ascii_sel.to_owned();
	let patch_prefill = hex_owned.clone();

	let layout_items = vec![
		MenuItem::new("Show Hex only")
			.lead(Icon::Expand)
			.on_click(move |app: &mut Tern| super::maximize_view(app, id, PrimaryMode::Hex)),
		MenuItem::new("Swap panes")
			.lead(Icon::Swap)
			.disabled(!split_open)
			.on_click(move |app: &mut Tern| super::swap_panes(app, id)),
		MenuItem::new("Close split")
			.lead(Icon::X)
			.disabled(!split_open)
			.on_click(move |app: &mut Tern| super::close_split(app, id)),
	];

	let items = vec![
		MenuItem::new(format!("Copy address ({ea_str})"))
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| copy_text(app, &ea_str, "address")),
		MenuItem::new("Copy hex bytes")
			.lead(Icon::Binary)
			.disabled(!has_hex)
			.on_click(move |app: &mut Tern| copy_text(app, &hex_owned, "hex bytes")),
		MenuItem::new("Copy ASCII")
			.lead(Icon::TextQuote)
			.disabled(!has_ascii)
			.on_click(move |app: &mut Tern| copy_text(app, &ascii_owned, "ASCII")),
		MenuItem::separator(),
		MenuItem::new("Sync in Disassembly")
			.lead(Icon::Code)
			.on_click(move |app: &mut Tern| sync_in_disasm(app, id, ea)),
		MenuItem::new("Patch bytes…")
			.lead(Icon::Wrench)
			.on_click(move |app: &mut Tern| open_patch_modal(app, id, ea, patch_prefill.clone())),
		MenuItem::new("Toggle VA / File Offset")
			.lead(Icon::Sliders)
			.checked(file_offsets)
			.on_click(move |app: &mut Tern| {
				if let Some(view) = app.stage.disasm_mut(id) {
					view.hex.file_offsets = !view.hex.file_offsets;
					view.hex.rev = view.hex.rev.wrapping_add(1);
				}
				app.render();
			}),
		MenuItem::separator(),
		MenuItem::new("Jump to address…")
			.lead(Icon::Compass)
			.keys("G")
			.on_click(move |app: &mut Tern| {
				super::open_modal(app, id, ActiveModal::Jump { query: String::new(), selected: 0 });
			}),
		MenuItem::new("Search byte sequence…")
			.lead(Icon::Search)
			.keys("⌥B")
			.on_click(move |app: &mut Tern| open_search_modal(app, id, SearchKind::Bytes)),
		MenuItem::submenu("Layout", layout_items).lead(Icon::Columns),
	];

	view_menus::open_at(app, x, y, items);
}

/// Opens the right-click context menu for a function row in the Navigator
/// sidebar.
pub fn function_row(app: &mut Tern, id: u64, x: f32, y: f32, ea: u64, name: String) {
	let ea_str = fmt_ea(app, id, ea);
	let bookmarked = is_bookmarked(app, id, ea);
	let name_for_rename = name.clone();
	let name_for_copy = name;

	let copy_items = vec![
		MenuItem::new("Copy function name")
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| copy_text(app, &name_for_copy, "function name")),
		MenuItem::new(format!("Copy address ({ea_str})"))
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| copy_text(app, &ea_str, "address")),
	];

	let items = vec![
		MenuItem::new("Jump to function")
			.lead(Icon::ArrowRight)
			.keys("enter")
			.on_click(move |app: &mut Tern| super::jump_to(app, id, ea)),
		MenuItem::new("Decompile function")
			.lead(Icon::Code)
			.keys("tab")
			.on_click(move |app: &mut Tern| {
				super::jump_to(app, id, ea);
				open_decompile_at(app, id, ea, false);
			}),
		MenuItem::new("Show CFG Graph")
			.lead(Icon::Flow)
			.keys("space")
			.on_click(move |app: &mut Tern| {
				super::jump_to(app, id, ea);
				super::set_mode(app, id, PrimaryMode::Graph);
				super::request_cfg(app, id, ea);
			}),
		MenuItem::new("Show Call Graph")
			.lead(Icon::Diagram)
			.on_click(move |app: &mut Tern| open_call_graph(app, id, ea, "both")),
		MenuItem::separator(),
		MenuItem::new("List xrefs to…")
			.lead(Icon::Link)
			.keys("X")
			.on_click(move |app: &mut Tern| super::open_xrefs_modal(app, id, ea, false)),
		MenuItem::new("List xrefs from…")
			.lead(Icon::ArrowRight)
			.keys("⌃X")
			.on_click(move |app: &mut Tern| super::open_xrefs_modal(app, id, ea, true)),
		MenuItem::separator(),
		MenuItem::new("Rename function…")
			.lead(Icon::Pen)
			.keys("N")
			.on_click(move |app: &mut Tern| {
				open_rename_for_ea(app, id, ea, Some(name_for_rename.clone()));
			}),
		MenuItem::new("Set function type…")
			.lead(Icon::Type)
			.keys("Y")
			.on_click(move |app: &mut Tern| open_set_type_for_ea(app, id, ea, None)),
		MenuItem::new("Toggle bookmark")
			.lead(Icon::Star)
			.keys("M")
			.checked(bookmarked)
			.on_click(move |app: &mut Tern| super::toggle_bookmark(app, id, ea)),
		MenuItem::separator(),
		MenuItem::submenu("Copy", copy_items).lead(Icon::Copy),
	];

	view_menus::open_at(app, x, y, items);
}

/// Opens the right-click context menu for a string literal row in the
/// Navigator sidebar.
pub fn string_row(app: &mut Tern, id: u64, x: f32, y: f32, ea: u64, text: String) {
	let ea_str = fmt_ea(app, id, ea);
	let bookmarked = is_bookmarked(app, id, ea);

	let items = vec![
		MenuItem::new("Jump to string")
			.lead(Icon::ArrowRight)
			.keys("enter")
			.on_click(move |app: &mut Tern| super::jump_to(app, id, ea)),
		MenuItem::new("Jump in Hex view")
			.lead(Icon::Binary)
			.on_click(move |app: &mut Tern| {
				show_in_hex(app, id, ea);
			}),
		MenuItem::new("List xrefs to…")
			.lead(Icon::Link)
			.keys("X")
			.on_click(move |app: &mut Tern| super::open_xrefs_modal(app, id, ea, false)),
		MenuItem::separator(),
		MenuItem::new("Rename symbol…")
			.lead(Icon::Pen)
			.keys("N")
			.on_click(move |app: &mut Tern| open_rename_for_ea(app, id, ea, None)),
		MenuItem::new("Toggle bookmark")
			.lead(Icon::Star)
			.keys("M")
			.checked(bookmarked)
			.on_click(move |app: &mut Tern| super::toggle_bookmark(app, id, ea)),
		MenuItem::separator(),
		MenuItem::new("Copy string value")
			.lead(Icon::Copy)
			.disabled(text.is_empty())
			.on_click(move |app: &mut Tern| copy_text(app, &text, "string")),
		MenuItem::new(format!("Copy address ({ea_str})"))
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| copy_text(app, &ea_str, "address")),
	];

	view_menus::open_at(app, x, y, items);
}

/// Opens the right-click context menu for a local type row in the Navigator
/// sidebar.
pub fn type_row(app: &mut Tern, id: u64, x: f32, y: f32, name: String, c_decl: Option<String>) {
	let cursor_ea = app.stage.disasm(id).map_or(0, |v| v.cursor_ea);
	let cursor_str = fmt_ea(app, id, cursor_ea);
	let resolved_decl = c_decl.filter(|s| !s.trim().is_empty()).or_else(|| {
		app.stage
			.disasm(id)
			.and_then(|v| v.sidebar.selected_type.as_ref())
			.filter(|d| d.name == name && !d.c_decl.trim().is_empty())
			.map(|d| d.c_decl.clone())
	});

	let name_inspect = name.clone();
	let name_apply = name.clone();
	let name_edit = name.clone();
	let name_copy = name.clone();
	let name_delete = name;

	let edit_decl = resolved_decl
		.clone()
		.unwrap_or_else(|| format!("struct {name_edit} {{\n\n}};"));

	let apply_label = if cursor_ea == 0 {
		String::from("Apply type at cursor EA")
	} else {
		format!("Apply type at {cursor_str}")
	};

	let mut items = vec![
		MenuItem::new("Inspect type layout")
			.lead(Icon::Eye)
			.on_click(move |app: &mut Tern| {
				super::request_type_detail(app, id, name_inspect.clone());
			}),
		MenuItem::new(apply_label)
			.lead(Icon::Type)
			.disabled(cursor_ea == 0)
			.on_click(move |app: &mut Tern| {
				let target = fmt_ea(app, id, cursor_ea);
				super::submit_op(
					app,
					id,
					DisasmOp::SetType { target, decl: name_apply.clone() },
					PendingKind::Mutation,
				);
			}),
		MenuItem::separator(),
		MenuItem::new("Edit C declaration…")
			.lead(Icon::Pen)
			.keys("Y")
			.on_click(move |app: &mut Tern| {
				super::open_modal(app, id, ActiveModal::SetType {
					target:        name_edit.clone(),
					is_local_type: true,
					value:         edit_decl.clone(),
				});
			}),
		MenuItem::new("New local type…")
			.lead(Icon::Plus)
			.on_click(move |app: &mut Tern| {
				super::open_modal(app, id, ActiveModal::SetType {
					target:        String::new(),
					is_local_type: true,
					value:         String::new(),
				});
			}),
		MenuItem::separator(),
		MenuItem::new("Copy type name")
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| copy_text(app, &name_copy, "type name")),
	];

	if let Some(decl) = resolved_decl {
		items.push(
			MenuItem::new("Copy C declaration")
				.lead(Icon::FileCode)
				.on_click(move |app: &mut Tern| copy_text(app, &decl, "C declaration")),
		);
	}

	items.push(MenuItem::separator());
	items.push(
		MenuItem::new("Delete local type")
			.lead(Icon::Trash)
			.danger()
			.on_click(move |app: &mut Tern| {
				super::submit_op(
					app,
					id,
					DisasmOp::DeleteType { name: name_delete.clone() },
					PendingKind::Mutation,
				);
			}),
	);

	view_menus::open_at(app, x, y, items);
}

/// Opens the right-click context menu for an Import, Export, or Segment symbol
/// row in the Navigator sidebar.
pub fn symbol_row(app: &mut Tern, id: u64, x: f32, y: f32, ea: u64, name: String) {
	let ea_str = fmt_ea(app, id, ea);
	let bookmarked = is_bookmarked(app, id, ea);
	let name_for_rename = name.clone();
	let name_for_copy = name;

	let items = vec![
		MenuItem::new("Jump to symbol")
			.lead(Icon::ArrowRight)
			.keys("enter")
			.on_click(move |app: &mut Tern| super::jump_to(app, id, ea)),
		MenuItem::new("Decompile")
			.lead(Icon::Code)
			.keys("tab")
			.on_click(move |app: &mut Tern| {
				super::jump_to(app, id, ea);
				open_decompile_at(app, id, ea, false);
			}),
		MenuItem::new("Jump in Hex view")
			.lead(Icon::Binary)
			.on_click(move |app: &mut Tern| show_in_hex(app, id, ea)),
		MenuItem::separator(),
		MenuItem::new("List xrefs to…")
			.lead(Icon::Link)
			.keys("X")
			.on_click(move |app: &mut Tern| super::open_xrefs_modal(app, id, ea, false)),
		MenuItem::new("Show Call Graph")
			.lead(Icon::Diagram)
			.on_click(move |app: &mut Tern| open_call_graph(app, id, ea, "both")),
		MenuItem::separator(),
		MenuItem::new("Rename symbol…")
			.lead(Icon::Pen)
			.keys("N")
			.on_click(move |app: &mut Tern| {
				open_rename_for_ea(app, id, ea, Some(name_for_rename.clone()));
			}),
		MenuItem::new("Set type…")
			.lead(Icon::Type)
			.keys("Y")
			.on_click(move |app: &mut Tern| open_set_type_for_ea(app, id, ea, None)),
		MenuItem::new("Toggle bookmark")
			.lead(Icon::Star)
			.keys("M")
			.checked(bookmarked)
			.on_click(move |app: &mut Tern| super::toggle_bookmark(app, id, ea)),
		MenuItem::separator(),
		MenuItem::new("Copy symbol name")
			.lead(Icon::Copy)
			.disabled(name_for_copy.is_empty())
			.on_click(move |app: &mut Tern| copy_text(app, &name_for_copy, "symbol name")),
		MenuItem::new(format!("Copy address ({ea_str})"))
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| copy_text(app, &ea_str, "address")),
	];

	view_menus::open_at(app, x, y, items);
}

/// Opens the right-click context menu for a saved Bookmark row in the
/// Navigator sidebar.
pub fn bookmark_row(app: &mut Tern, id: u64, x: f32, y: f32, ea: u64, note: String) {
	let ea_str = fmt_ea(app, id, ea);

	let mut items = vec![
		MenuItem::new("Jump to bookmark")
			.lead(Icon::ArrowRight)
			.keys("enter")
			.on_click(move |app: &mut Tern| super::jump_to(app, id, ea)),
		MenuItem::new("Jump in Hex view")
			.lead(Icon::Binary)
			.on_click(move |app: &mut Tern| show_in_hex(app, id, ea)),
		MenuItem::new("List xrefs to…")
			.lead(Icon::Link)
			.keys("X")
			.on_click(move |app: &mut Tern| super::open_xrefs_modal(app, id, ea, false)),
		MenuItem::separator(),
		MenuItem::new(format!("Copy address ({ea_str})"))
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| copy_text(app, &ea_str, "address")),
	];

	if !note.trim().is_empty() {
		items.push(
			MenuItem::new("Copy bookmark note")
				.lead(Icon::Copy)
				.on_click(move |app: &mut Tern| copy_text(app, &note, "bookmark note")),
		);
	}

	items.push(MenuItem::separator());
	items.push(
		MenuItem::new("Remove bookmark")
			.lead(Icon::Trash)
			.danger()
			.on_click(move |app: &mut Tern| super::toggle_bookmark(app, id, ea)),
	);

	view_menus::open_at(app, x, y, items);
}

/// Opens the right-click context menu for the horizontal address-space
/// Navigation Band at `ea`.
pub fn navband(app: &mut Tern, id: u64, x: f32, y: f32, ea: u64) {
	let ea_str = fmt_ea(app, id, ea);
	let entry_ea = app.stage.disasm(id).map_or(0, |v| v.meta.entry_ea);
	let bookmarked = is_bookmarked(app, id, ea);

	let items = vec![
		MenuItem::new(format!("Jump to {ea_str}"))
			.lead(Icon::ArrowRight)
			.on_click(move |app: &mut Tern| super::jump_to(app, id, ea)),
		MenuItem::new("Jump to entry point")
			.lead(Icon::Compass)
			.disabled(entry_ea == 0)
			.on_click(move |app: &mut Tern| super::jump_to(app, id, entry_ea)),
		MenuItem::new("Jump anywhere…")
			.lead(Icon::Search)
			.keys("G")
			.on_click(move |app: &mut Tern| {
				super::open_modal(app, id, ActiveModal::Jump { query: String::new(), selected: 0 });
			}),
		MenuItem::separator(),
		MenuItem::new("List xrefs to…")
			.lead(Icon::Link)
			.keys("X")
			.on_click(move |app: &mut Tern| super::open_xrefs_modal(app, id, ea, false)),
		MenuItem::new("Jump in Hex view")
			.lead(Icon::Binary)
			.on_click(move |app: &mut Tern| show_in_hex(app, id, ea)),
		MenuItem::new("Toggle bookmark")
			.lead(Icon::Star)
			.keys("M")
			.checked(bookmarked)
			.on_click(move |app: &mut Tern| super::toggle_bookmark(app, id, ea)),
		MenuItem::separator(),
		MenuItem::new(format!("Copy address ({ea_str})"))
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| copy_text(app, &ea_str, "address")),
		MenuItem::new("Refresh navigation band")
			.lead(Icon::Refresh)
			.on_click(move |app: &mut Tern| {
				super::submit_op(app, id, DisasmOp::NavBand { buckets: 512 }, PendingKind::NavBand);
			}),
	];

	view_menus::open_at(app, x, y, items);
}

// ---------------------------------------------------------------------------
// Submenu Builders
// ---------------------------------------------------------------------------

fn build_disasm_copy_submenu(
	ea_str: String,
	line_text: String,
	bytes_hex: String,
	token_text: Option<String>,
) -> MenuItem<Tern> {
	let mut copy_items = Vec::with_capacity(4);
	copy_items.push(
		MenuItem::new(format!("Copy address ({ea_str})"))
			.lead(Icon::Copy)
			.on_click(move |app: &mut Tern| copy_text(app, &ea_str, "address")),
	);
	if let Some(tok) = token_text.filter(|s| !s.trim().is_empty()) {
		let preview = truncate_preview(&tok, 24);
		copy_items.push(
			MenuItem::new(format!("Copy highlight/token \"{preview}\""))
				.lead(Icon::Copy)
				.on_click(move |app: &mut Tern| copy_text(app, &tok, "token")),
		);
	}
	if !line_text.trim().is_empty() {
		copy_items.push(
			MenuItem::new("Copy line")
				.lead(Icon::Copy)
				.on_click(move |app: &mut Tern| copy_text(app, &line_text, "line")),
		);
	}
	if !bytes_hex.trim().is_empty() {
		copy_items.push(
			MenuItem::new("Copy raw bytes")
				.lead(Icon::Binary)
				.on_click(move |app: &mut Tern| copy_text(app, &bytes_hex, "raw bytes")),
		);
	}
	MenuItem::submenu("Copy", copy_items).lead(Icon::Copy)
}

fn build_jump_submenu(app: &Tern, id: u64, ea: u64) -> MenuItem<Tern> {
	let (entry_ea, has_back, has_forward) = app.stage.disasm(id).map_or((0, false, false), |v| {
		(v.meta.entry_ea, !v.nav_back.is_empty(), !v.nav_forward.is_empty())
	});
	let bookmarked = is_bookmarked(app, id, ea);

	let items = vec![
		MenuItem::new("Jump anywhere…")
			.lead(Icon::Search)
			.keys("G")
			.on_click(move |app: &mut Tern| {
				super::open_modal(app, id, ActiveModal::Jump { query: String::new(), selected: 0 });
			}),
		MenuItem::new("Jump to entry point")
			.lead(Icon::ArrowRight)
			.disabled(entry_ea == 0)
			.on_click(move |app: &mut Tern| super::jump_to(app, id, entry_ea)),
		MenuItem::separator(),
		MenuItem::new("Previous position")
			.lead(Icon::Back)
			.keys("esc")
			.disabled(!has_back)
			.on_click(move |app: &mut Tern| {
				super::nav_back(app, id);
			}),
		MenuItem::new("Next position")
			.lead(Icon::Forward)
			.keys("⌘]")
			.disabled(!has_forward)
			.on_click(move |app: &mut Tern| {
				super::nav_forward(app, id);
			}),
		MenuItem::separator(),
		MenuItem::new("Toggle bookmark")
			.lead(Icon::Star)
			.keys("M")
			.checked(bookmarked)
			.on_click(move |app: &mut Tern| super::toggle_bookmark(app, id, ea)),
	];
	MenuItem::submenu("Jump", items).lead(Icon::Compass)
}

fn build_xrefs_submenu(id: u64, ea: u64, target_ea: u64) -> MenuItem<Tern> {
	let items = vec![
		MenuItem::new("List xrefs to…")
			.lead(Icon::ArrowLeft)
			.keys("X")
			.on_click(move |app: &mut Tern| super::open_xrefs_modal(app, id, target_ea, false)),
		MenuItem::new("List xrefs from…")
			.lead(Icon::ArrowRight)
			.keys("⌃X")
			.on_click(move |app: &mut Tern| super::open_xrefs_modal(app, id, ea, true)),
		MenuItem::separator(),
		MenuItem::new("Call graph (callers & callees)")
			.lead(Icon::Diagram)
			.on_click(move |app: &mut Tern| open_call_graph(app, id, target_ea, "both")),
		MenuItem::new("Callers graph")
			.lead(Icon::ArrowLeft)
			.on_click(move |app: &mut Tern| open_call_graph(app, id, target_ea, "callers")),
		MenuItem::new("Callees graph")
			.lead(Icon::ArrowRight)
			.on_click(move |app: &mut Tern| open_call_graph(app, id, target_ea, "callees")),
	];
	MenuItem::submenu("Cross-references", items).lead(Icon::Link)
}

fn build_convert_submenu(id: u64, ea: u64) -> MenuItem<Tern> {
	let array_items: Vec<MenuItem<Tern>> = [4u32, 8, 16, 32, 64, 256]
		.into_iter()
		.map(|count| {
			MenuItem::new(format!("{count} elements")).on_click(move |app: &mut Tern| {
				super::submit_op(app, id, DisasmOp::MakeArray { ea, count }, PendingKind::Mutation);
			})
		})
		.collect();

	let items = vec![
		MenuItem::new("Code")
			.lead(Icon::Code)
			.keys("C")
			.on_click(move |app: &mut Tern| {
				super::submit_op(app, id, DisasmOp::MakeCode { ea }, PendingKind::Mutation);
			}),
		MenuItem::separator(),
		MenuItem::new("Data: Byte (db)")
			.lead(Icon::Hash)
			.on_click(move |app: &mut Tern| {
				super::submit_op(app, id, DisasmOp::MakeData { ea, size: 1 }, PendingKind::Mutation);
			}),
		MenuItem::new("Data: Word (dw)")
			.lead(Icon::Hash)
			.on_click(move |app: &mut Tern| {
				super::submit_op(app, id, DisasmOp::MakeData { ea, size: 2 }, PendingKind::Mutation);
			}),
		MenuItem::new("Data: Dword (dd)")
			.lead(Icon::Hash)
			.keys("D")
			.on_click(move |app: &mut Tern| {
				super::submit_op(app, id, DisasmOp::MakeData { ea, size: 4 }, PendingKind::Mutation);
			}),
		MenuItem::new("Data: Qword (dq)")
			.lead(Icon::Hash)
			.on_click(move |app: &mut Tern| {
				super::submit_op(app, id, DisasmOp::MakeData { ea, size: 8 }, PendingKind::Mutation);
			}),
		MenuItem::separator(),
		MenuItem::new("String literal")
			.lead(Icon::TextQuote)
			.keys("A")
			.on_click(move |app: &mut Tern| {
				super::submit_op(app, id, DisasmOp::MakeString { ea }, PendingKind::Mutation);
			}),
		MenuItem::submenu("Array…", array_items).lead(Icon::List),
		MenuItem::separator(),
		MenuItem::new("Create function")
			.lead(Icon::Braces)
			.keys("P")
			.on_click(move |app: &mut Tern| {
				super::submit_op(app, id, DisasmOp::MakeFunction { ea }, PendingKind::Mutation);
			}),
		MenuItem::new("Undefine")
			.lead(Icon::Eraser)
			.keys("U")
			.danger()
			.on_click(move |app: &mut Tern| {
				super::submit_op(app, id, DisasmOp::Undefine { ea }, PendingKind::Mutation);
			}),
	];
	MenuItem::submenu("Convert / Define", items).lead(Icon::Cpu)
}

fn build_operand_submenu(id: u64, ea: u64) -> MenuItem<Tern> {
	let op_item = |label: &str, key: Option<&str>, repr: OperandRepr| {
		let mut m = MenuItem::new(label).on_click(move |app: &mut Tern| {
			super::submit_op(
				app,
				id,
				DisasmOp::SetOperandRepr { ea, op_index: 0, repr },
				PendingKind::Mutation,
			);
		});
		if let Some(k) = key {
			m = m.keys(k);
		}
		m
	};

	let items = vec![
		op_item("Hexadecimal", Some("H"), OperandRepr::Hex),
		op_item("Decimal", None, OperandRepr::Decimal),
		op_item("Character", Some("R"), OperandRepr::Char),
		op_item("Binary", None, OperandRepr::Binary),
		op_item("Offset", Some("O"), OperandRepr::Offset),
		MenuItem::separator(),
		op_item("Change sign", None, OperandRepr::Negate),
		op_item("Bitwise negate", None, OperandRepr::Invert),
	];
	MenuItem::submenu("Operand type", items).lead(Icon::Sliders)
}

fn build_comments_submenu(id: u64, ea: u64) -> MenuItem<Tern> {
	let items = vec![
		MenuItem::new("Regular comment…")
			.lead(Icon::Message)
			.keys(":")
			.on_click(move |app: &mut Tern| {
				open_comment_for_ea(app, id, ea, false, Some("regular"));
			}),
		MenuItem::new("Repeatable comment…")
			.lead(Icon::Repeat)
			.keys(";")
			.on_click(move |app: &mut Tern| {
				open_comment_for_ea(app, id, ea, true, Some("repeatable"));
			}),
		MenuItem::separator(),
		MenuItem::new("Anterior line…")
			.lead(Icon::ArrowUp)
			.on_click(move |app: &mut Tern| {
				open_comment_for_ea(app, id, ea, false, Some("anterior"));
			}),
		MenuItem::new("Posterior line…")
			.lead(Icon::ArrowDown)
			.on_click(move |app: &mut Tern| {
				open_comment_for_ea(app, id, ea, false, Some("posterior"));
			}),
	];
	MenuItem::submenu("Comments", items).lead(Icon::Message)
}

fn build_patch_submenu(id: u64, ea: u64, arch: &str, bytes_hex: String) -> MenuItem<Tern> {
	let nops = nop_bytes_for_arch(arch, count_hex_bytes(&bytes_hex));
	let nop_label = if is_arm64_arch(arch) {
		"Fill with NOPs (ARM64)"
	} else {
		"Fill with NOPs (0x90)"
	};

	let items = vec![
		MenuItem::new("Patch bytes…")
			.lead(Icon::Pen)
			.on_click(move |app: &mut Tern| open_patch_modal(app, id, ea, bytes_hex.clone())),
		MenuItem::new(nop_label)
			.lead(Icon::Eraser)
			.danger()
			.on_click(move |app: &mut Tern| {
				super::submit_op(
					app,
					id,
					DisasmOp::PatchBytes { ea, bytes: nops.clone() },
					PendingKind::Mutation,
				);
			}),
		MenuItem::separator(),
		MenuItem::new("Show patched bytes")
			.lead(Icon::List)
			.on_click(move |app: &mut Tern| show_drawer_tab(app, id, DrawerTab::Patches)),
	];
	MenuItem::submenu("Patch program", items).lead(Icon::Wrench)
}

fn build_search_submenu(id: u64) -> MenuItem<Tern> {
	let items = vec![
		MenuItem::new("Search text…")
			.lead(Icon::Search)
			.keys("⌘F")
			.on_click(move |app: &mut Tern| open_search_modal(app, id, SearchKind::Text)),
		MenuItem::new("Search sequence of bytes…")
			.lead(Icon::Binary)
			.keys("⌥B")
			.on_click(move |app: &mut Tern| open_search_modal(app, id, SearchKind::Bytes)),
		MenuItem::new("Search immediate value…")
			.lead(Icon::Hash)
			.keys("⌥I")
			.on_click(move |app: &mut Tern| open_search_modal(app, id, SearchKind::Immediate)),
	];
	MenuItem::submenu("Search", items).lead(Icon::Search)
}

fn build_view_layout_submenu(app: &Tern, id: u64, ea: u64) -> MenuItem<Tern> {
	let (mode, split_open, split_comp, show_bytes, demangle, side_open, insp_open, drawer_open) =
		app.session.pane(id).and_then(Pane::disasm).map_or(
			(PrimaryMode::Linear, false, SplitCompanion::Pseudo, true, true, true, false, false),
			|b| {
				(
					b.mode,
					b.split_open,
					b.split_companion,
					b.show_bytes,
					b.demangle,
					!b.side_collapsed,
					b.inspector_open,
					b.drawer_open,
				)
			},
		);

	let (mode_label, mode_icon) = if mode == PrimaryMode::Graph {
		("Linear view", Icon::List)
	} else {
		("Graph view", Icon::Flow)
	};

	let sync_items = vec![
		MenuItem::new("Pseudocode")
			.lead(Icon::Code)
			.checked(split_open && split_comp == SplitCompanion::Pseudo)
			.on_click(move |app: &mut Tern| {
				super::set_secondary_mode(app, id, PrimaryMode::Pseudo);
			}),
		MenuItem::new("Hex View")
			.lead(Icon::Binary)
			.checked(split_open && split_comp == SplitCompanion::Hex)
			.on_click(move |app: &mut Tern| {
				super::set_secondary_mode(app, id, PrimaryMode::Hex);
			}),
		MenuItem::new("Call Graph")
			.lead(Icon::Diagram)
			.checked(split_open && split_comp == SplitCompanion::CallGraph)
			.on_click(move |app: &mut Tern| open_call_graph(app, id, ea, "both")),
		MenuItem::new("Disassembly")
			.lead(Icon::List)
			.on_click(move |app: &mut Tern| {
				super::set_secondary_mode(app, id, PrimaryMode::Linear);
			}),
		MenuItem::new("Graph")
			.lead(Icon::Flow)
			.on_click(move |app: &mut Tern| {
				super::set_secondary_mode(app, id, PrimaryMode::Graph);
			}),
		MenuItem::separator(),
		MenuItem::new("Swap panes")
			.lead(Icon::Swap)
			.disabled(!split_open)
			.on_click(move |app: &mut Tern| super::swap_panes(app, id)),
		MenuItem::new("Close split (single view)")
			.lead(Icon::X)
			.disabled(!split_open)
			.on_click(move |app: &mut Tern| super::close_split(app, id)),
	];

	let items = vec![
		MenuItem::new(mode_label)
			.lead(mode_icon)
			.keys("space")
			.on_click(move |app: &mut Tern| super::toggle_graph_mode(app, id)),
		MenuItem::separator(),
		MenuItem::new("Show raw opcode bytes")
			.checked(show_bytes)
			.on_click(move |app: &mut Tern| super::toggle_show_bytes(app, id)),
		MenuItem::new("Demangle symbol names")
			.checked(demangle)
			.on_click(move |app: &mut Tern| super::toggle_demangle(app, id)),
		MenuItem::separator(),
		MenuItem::submenu("Synchronize split with", sync_items).lead(Icon::Split),
		MenuItem::separator(),
		MenuItem::new("Toggle Navigator sidebar")
			.lead(Icon::DockLeft)
			.keys("[")
			.checked(side_open)
			.on_click(move |app: &mut Tern| super::toggle_sidebar(app, id)),
		MenuItem::new("Toggle Inspector sheet")
			.lead(Icon::DockRight)
			.keys("]")
			.checked(insp_open)
			.on_click(move |app: &mut Tern| super::toggle_inspector(app, id)),
		MenuItem::new("Toggle Python REPL drawer")
			.lead(Icon::DockDown)
			.keys("⌘J")
			.checked(drawer_open)
			.on_click(move |app: &mut Tern| super::toggle_drawer(app, id, None)),
	];

	MenuItem::submenu("View & Layout", items).lead(Icon::Columns)
}

// ---------------------------------------------------------------------------
// Action & Formatting Helpers
// ---------------------------------------------------------------------------

fn fmt_ea(app: &Tern, id: u64, ea: u64) -> String {
	app.stage
		.disasm(id)
		.map_or_else(|| format!("0x{ea:x}"), |v| v.fmt_ea(ea))
}

fn is_bookmarked(app: &Tern, id: u64, ea: u64) -> bool {
	app.session
		.pane(id)
		.and_then(Pane::disasm)
		.is_some_and(|b| b.bookmarks.iter().any(|m| m.ea == ea))
}

fn truncate_preview(raw: &str, max_chars: usize) -> String {
	let mut out = String::new();
	let mut count = 0usize;
	let mut prev_space = true;
	for ch in raw.chars() {
		let is_ws = ch.is_whitespace();
		if is_ws {
			if prev_space {
				continue;
			}
			prev_space = true;
		} else {
			prev_space = false;
		}
		if count >= max_chars {
			out.push('…');
			break;
		}
		out.push(if is_ws { ' ' } else { ch });
		count += 1;
	}
	out.trim_end().to_owned()
}

fn open_rename_for_ea(app: &mut Tern, id: u64, ea: u64, fallback_name: Option<String>) {
	let (target, old_name) = app.stage.disasm(id).map_or_else(
		|| (format!("0x{ea:x}"), fallback_name.unwrap_or_default()),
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
				.or(fallback_name)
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

fn open_set_type_for_ea(app: &mut Tern, id: u64, ea: u64, fallback_decl: Option<String>) {
	let (target, value) = app.stage.disasm(id).map_or_else(
		|| (format!("0x{ea:x}"), fallback_decl.unwrap_or_default()),
		|v| {
			let cur_ty = v
				.inspector
				.ea_info
				.as_ref()
				.filter(|i| i.ea == ea)
				.and_then(|i| i.ty.clone())
				.or(fallback_decl)
				.unwrap_or_default();
			(v.fmt_ea(ea), cur_ty)
		},
	);
	super::open_modal(app, id, ActiveModal::SetType { target, is_local_type: false, value });
}

fn open_comment_for_ea(app: &mut Tern, id: u64, ea: u64, repeatable: bool, kind: Option<&str>) {
	let value = app
		.stage
		.disasm(id)
		.and_then(|v| v.inspector.ea_info.as_ref().filter(|i| i.ea == ea))
		.and_then(|i| match kind {
			Some("repeatable") => i.rpt_comment.clone(),
			Some("regular") | None => i.comment.clone(),
			_ => None,
		})
		.unwrap_or_default();
	super::open_modal(app, id, ActiveModal::Comment {
		ea,
		repeatable,
		kind: kind.map(str::to_owned),
		value,
	});
}

fn open_search_modal(app: &mut Tern, id: u64, kind: SearchKind) {
	super::open_modal(app, id, ActiveModal::Search {
		kind,
		query: String::new(),
		hits: Vec::new(),
		selected: 0,
		searching: false,
	});
}

fn open_patch_modal(app: &mut Tern, id: u64, ea: u64, hex_input: String) {
	super::open_modal(app, id, ActiveModal::PatchBytes { ea, hex_input });
}

fn open_call_graph(app: &mut Tern, id: u64, ea: u64, dir: &str) {
	super::set_split_companion(app, id, SplitCompanion::CallGraph);
	super::request_call_graph(app, id, ea, 2, dir);
}

fn open_decompile_at(app: &mut Tern, id: u64, ea: u64, force_refresh: bool) {
	let (mode, split_open, split_comp, il_level) = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.map_or((PrimaryMode::Linear, false, SplitCompanion::Pseudo, None), |b| {
			(b.mode, b.split_open, b.split_companion, b.il_level.clone())
		});
	let pseudo_visible =
		mode == PrimaryMode::Pseudo || (split_open && split_comp == SplitCompanion::Pseudo);
	if !pseudo_visible {
		super::set_secondary_mode(app, id, PrimaryMode::Pseudo);
	}
	let func_ea = app.stage.disasm(id).map_or(ea, |v| {
		v.find_func_containing(ea)
			.or(v.current_func_ea)
			.unwrap_or(ea)
	});
	if func_ea != 0 && (force_refresh || !pseudo_visible) {
		super::request_decompile(app, id, func_ea, il_level);
		app.render();
	}
}

fn switch_il_level(app: &mut Tern, id: u64, fallback_ea: u64, level: String) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.il_level = Some(level.clone());
	}
	let fea = app
		.stage
		.disasm(id)
		.and_then(|v| {
			v.pseudo
				.func
				.as_ref()
				.map(|f| f.func_ea)
				.or(v.current_func_ea)
				.or(Some(v.cursor_ea))
		})
		.unwrap_or(fallback_ea);
	if fea != 0 {
		super::request_decompile(app, id, fea, Some(level));
		app.render();
	}
}

fn show_in_hex(app: &mut Tern, id: u64, ea: u64) {
	let primary_is_hex = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.is_some_and(|b| b.mode == PrimaryMode::Hex);
	if !primary_is_hex {
		super::set_secondary_mode(app, id, PrimaryMode::Hex);
	}
	super::jump_to(app, id, ea);
}

fn sync_in_disasm(app: &mut Tern, id: u64, ea: u64) {
	let need_secondary = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.is_some_and(|b| {
			!b.split_open && !matches!(b.mode, PrimaryMode::Linear | PrimaryMode::Graph)
		});
	if need_secondary {
		super::set_secondary_mode(app, id, PrimaryMode::Linear);
	}
	super::sync_ea(app, id, ea);
}

fn jump_in_split_pane(app: &mut Tern, id: u64, target_ea: u64) {
	let (mode, split_open) = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.map_or((PrimaryMode::Linear, false), |b| (b.mode, b.split_open));
	if !split_open {
		let companion = if mode == PrimaryMode::Pseudo {
			PrimaryMode::Linear
		} else {
			PrimaryMode::Pseudo
		};
		super::set_secondary_mode(app, id, companion);
	}
	super::jump_to(app, id, target_ea);
}

fn show_drawer_tab(app: &mut Tern, id: u64, tab: DrawerTab) {
	if let Some(pane) = app.session.pane_mut(id)
		&& let Some(b) = pane.disasm_mut()
	{
		b.drawer_open = true;
		b.drawer_tab = tab;
	}
	if tab == DrawerTab::Patches {
		super::submit_op(app, id, DisasmOp::PatchedBytes, PendingKind::PatchedBytes);
	}
	if let Some(view) = app.stage.disasm_mut(id) {
		view.drawer.rev = view.drawer.rev.wrapping_add(1);
	}
	app.render();
}

fn clear_all_highlights(app: &mut Tern, id: u64) {
	if let Some(view) = app.stage.disasm_mut(id) {
		view.linear.highlight = None;
		view.linear.locked_highlights.clear();
		view.pseudo.highlight = None;
		view.pseudo.rev = view.pseudo.rev.wrapping_add(1);
	}
	app.render();
}

fn collect_full_pseudocode(app: &Tern, id: u64) -> Option<String> {
	let func = app.stage.disasm(id)?.pseudo.func.as_ref()?;
	let mut out = String::new();
	for (idx, line) in func.lines.iter().enumerate() {
		if idx > 0 {
			out.push('\n');
		}
		for tok in &line.tokens {
			out.push_str(&tok.text);
		}
	}
	(!out.is_empty()).then_some(out)
}

fn count_hex_bytes(bytes_hex: &str) -> usize {
	let nibbles = bytes_hex.bytes().filter(u8::is_ascii_hexdigit).count();
	(nibbles / 2).clamp(1, 16)
}

fn is_arm64_arch(arch: &str) -> bool {
	let lower = arch.to_ascii_lowercase();
	lower.contains("arm64") || lower.contains("aarch64")
}

fn nop_bytes_for_arch(arch: &str, byte_len: usize) -> Vec<u8> {
	if is_arm64_arch(arch) {
		let insns = (byte_len / 4).max(1);
		let mut out = Vec::with_capacity(insns * 4);
		for _ in 0..insns {
			out.extend_from_slice(&[0x1f, 0x20, 0x03, 0xd5]);
		}
		out
	} else {
		vec![0x90; byte_len.max(1)]
	}
}

fn format_il_label(raw: &str) -> String {
	match raw.to_ascii_lowercase().as_str() {
		"pseudocode" => String::from("Pseudocode"),
		"microcode" => String::from("Microcode"),
		"hlil" => String::from("HLIL"),
		"mlil" => String::from("MLIL"),
		"llil" => String::from("LLIL"),
		"decompiler" => String::from("Decompiler"),
		other => {
			let mut chars = other.chars();
			chars.next().map_or_else(String::new, |first| {
				format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
			})
		},
	}
}
