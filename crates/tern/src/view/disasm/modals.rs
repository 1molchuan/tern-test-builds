//! Floating Geist Glass modals for `DisasmBlock`.
//!
//! Covers Jump Anywhere (`G`), Cross-References (`X` / `Ctrl+X`), Rename (`N`),
//! Set C Type / Local Type (`Y`), Comment (`;` / `:`), Binary Search
//! (`⌘F` / `Alt+B` / `Alt+I`), and Patch Bytes.

use stencil_disasm::{DisasmOp, SearchHit, SearchKind, XrefEntry};
use stencil_kit::ToastLevel;
use stencil_ui::{AttrValue, Event, EventKind, Key, KeyPress, NodeId, Ui, ui};

use super::{ActiveModal, DisasmView, PendingKind};
use crate::{
	session::{Pane, disasm::DisasmBlock},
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

	// Xrefs live in `view.inspector.xrefs` and arrive via `inspector.rev`.
	let xref_rev = view.inspector.rev.to_string();
	let xrefs_stale = matches!(view.modal, ActiveModal::Xrefs { .. })
		&& existing_card
			.and_then(|c| find_slot(ui, c, "list"))
			.is_none_or(|n| !attr_eq(ui, n, "data-xref-rev", &xref_rev));

	if same_modal && view.modal_rendered == view.modal_rev && !xrefs_stale {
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
		ActiveModal::Comment { ea, kind, .. } => format!("comment:{ea:x}:{kind:?}"),
		ActiveModal::Search { .. } => String::from("search"),
		ActiveModal::PatchBytes { ea, .. } => format!("patch:{ea:x}"),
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
	);
	let card_cls = if wide { "da-modal wide" } else { "da-modal" };

	let shell = ui!(ui, view.modal_host =>
		<div ref=scrim class="da-modal-scrim">
			<div ref=card class={card_cls} data-modal={key.to_owned()} role="dialog"/>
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
		ActiveModal::Comment { ea, repeatable, value, .. } => {
			mount_comment(ui, shell.card, view, id, *ea, *repeatable, value);
		},
		ActiveModal::Search { kind, query, hits, selected, searching } => {
			mount_search(ui, shell.card, view, id, *kind, query, hits, *selected, *searching);
		},
		ActiveModal::PatchBytes { ea, hex_input } => {
			mount_patch_bytes(ui, shell.card, view, id, *ea, hex_input);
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
		ActiveModal::Comment { repeatable, .. } => {
			if let Some(tog) = find_slot(ui, card, "toggle") {
				ui.toggle_class(tog, "on", *repeatable);
			}
		},
		ActiveModal::Search { kind, hits, selected, searching, .. } => {
			if let Some(seg) = find_slot(ui, card, "seg") {
				sync_search_tabs(ui, seg, *kind);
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
				ui.set_text(status, &msg);
				ui.toggle_class(status, "is-err", is_err);
			}
		},
		ActiveModal::None | ActiveModal::Rename { .. } | ActiveModal::SetType { .. } => {},
	}
}

// ---------------------------------------------------------------------------
// Jump Anywhere (`G`)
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
				<input ref=input class="da-modal-in mono" placeholder="0x401000, off:0x100, function, export, import, segment…" autocomplete="off" spellcheck="false"/>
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
		let row_cls = if idx == sel {
			"da-modal-row on"
		} else {
			"da-modal-row"
		};
		let ea_str = view.fmt_ea(item.ea);
		let row = ui!(ui, list =>
			<div class={row_cls}>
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
			items.push(JumpItem {
				ea:     func.ea,
				kind:   "Func",
				label:  label.to_owned(),
				detail: func.seg.clone(),
				score:  score + 30,
			});
		}
	}

	for exp in &view.sidebar.exports {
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
// Cross-References (`X` / `Ctrl+X`)
// ---------------------------------------------------------------------------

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
		let row_cls = if idx == sel {
			"da-modal-row da-xref-row on"
		} else {
			"da-modal-row da-xref-row"
		};
		let ea_str = view.fmt_ea(entry.ea);
		let func = entry.func.unwrap_or_else(|| String::from("—"));
		let kind = if entry.kind.is_empty() {
			String::from("ref")
		} else {
			entry.kind
		};
		let preview = entry.preview;
		let row = ui!(ui, list =>
			<div class={row_cls}>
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
// Rename (`N`)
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
// Set Type (`Y`)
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
// Comment (`;` / `:`)
// ---------------------------------------------------------------------------

fn mount_comment(
	ui: &mut Ui<Tern>,
	card: NodeId,
	view: &DisasmView,
	id: u64,
	ea: u64,
	repeatable: bool,
	value: &str,
) {
	let title = format!("Comment · {}", view.fmt_ea(ea));
	let tog_cls = if repeatable {
		"btn sm da-modal-toggle on"
	} else {
		"btn sm da-modal-toggle"
	};
	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
				<button ref=toggle class={tog_cls} data-slot="toggle">{"Repeatable"}</button>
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

	ui.on(r.toggle, EventKind::Click, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		if let Some(v) = app.stage.disasm_mut(id)
			&& let ActiveModal::Comment { repeatable, .. } = &mut v.modal
		{
			*repeatable = !*repeatable;
			v.modal_rev = v.modal_rev.wrapping_add(1);
		}
		app.render();
	});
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
// Search (`⌘F` / `Alt+B` / `Alt+I`)
// ---------------------------------------------------------------------------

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
				<div ref=seg class="da-modal-seg" data-slot="seg">
					<button ref=btn_text class="da-modal-seg-btn" data-kind="text">{"Text"}</button>
					<button ref=btn_bytes class="da-modal-seg-btn" data-kind="bytes">{"Bytes"}</button>
					<button ref=btn_imm class="da-modal-seg-btn" data-kind="imm">{"Immediate"}</button>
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
		String::from("Press Enter to search")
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
		let row_cls = if idx == sel {
			"da-modal-row da-hit-row on"
		} else {
			"da-modal-row da-hit-row"
		};
		let ea_str = view.fmt_ea(hit.ea);
		let ctx = hit.context.clone();
		let prev = hit.preview.clone();
		let row = ui!(ui, list =>
			<div class={row_cls}>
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
			hits.clear();
			*selected = 0;
			*searching = true;
			v.modal_rev = rev;
			Some((*kind, q, rev))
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
// Patch Bytes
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
	let status_cls = if is_err {
		"da-modal-status is-err"
	} else {
		"da-modal-status"
	};

	let r = ui!(ui, card =>
		<div class="da-modal-body">
			<div class="da-modal-head">
				<span class="da-modal-title">{title}</span>
			</div>
			<div class="da-modal-field">
				<input ref=input class="da-modal-in mono" placeholder="90 90 90 (hex bytes)" autocomplete="off" spellcheck="false"/>
			</div>
			<div ref=status class={status_cls} data-slot="status">{preview}</div>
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
		_ => return false,
	};
	if count == 0 {
		return true;
	}
	match &mut view.modal {
		ActiveModal::Jump { selected, .. }
		| ActiveModal::Xrefs { selected, .. }
		| ActiveModal::Search { selected, .. } => {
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
	}
}

// ---------------------------------------------------------------------------
// Parsing & fuzzy matching helpers
// ---------------------------------------------------------------------------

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
	if rest.is_empty() {
		return None;
	}
	if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
		u64::from_str_radix(hex, 16).ok()
	} else if let Some(hex) = rest.strip_suffix('h').or_else(|| rest.strip_suffix('H')) {
		u64::from_str_radix(hex, 16).ok()
	} else {
		rest.parse::<u64>().ok()
	}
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
