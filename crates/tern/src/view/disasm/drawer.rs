//! Bottom collapsible drawer for `DisasmBlock`: Python REPL, Output Log, and
//! Patched Bytes manager.

use std::{
	cell::{Cell, RefCell},
	rc::Rc,
};

use stencil_disasm::DisasmOp;
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, Key, NodeId, ScrollBlock, Ui, ui};

use super::{BackendPhase, DisasmView, DrawerState, PendingKind, ReplEntry};
use crate::{
	session::{
		Pane,
		disasm::{DisasmBlock, DrawerTab},
	},
	view::Tern,
};

/// Mounts the bottom drawer inside `parent` and records DOM handles on `state`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64, state: &mut DrawerState) {
	let r = ui!(ui, parent =>
		<section class="da-drawer" aria-label="Disassembler Drawer">
			<header class="da-drawer-head">
				<div ref=tabs class="da-drawer-tabs" role="tablist"/>
				<div class="da-drawer-acts">
					<button ref=clear_btn class="btn sm quiet" title="Clear transcript or log">{"Clear"}</button>
					<button ref=close_btn class="btn sm quiet" title="Close drawer (⌘J)" aria-label="Close drawer">
						<i:x/>
					</button>
				</div>
			</header>
			<div ref=body class="da-drawer-body"/>
			<div ref=repl_bar class="da-repl-bar">
				<span class="da-repl-prompt da-mono">{">>>"}</span>
				<input ref=input_node class="da-repl-input da-mono" autocomplete="off" spellcheck="false"
					placeholder="Python snippet (idaapi / bv / currentProgram)…"/>
				<button ref=run_btn class="btn sm tint da-repl-run" title="Run Python snippet (Enter)">{"Run"}</button>
			</div>
		</section>
	);

	let hist_pos: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
	let saved_draft: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
	let input_node = r.input_node;

	// Input editing updates state and resets history browsing cursor.
	let hp_in = Rc::clone(&hist_pos);
	ui.on(input_node, EventKind::Input, move |app: &mut Tern, ev| {
		let val = app.ui.input_value(ev.target).to_owned();
		hp_in.set(None);
		if let Some(view) = app.stage.disasm_mut(id) {
			view.drawer.input = val;
		}
	});

	// Enter executes, Up/Down cycle command history, Escape returns focus to
	// block root.
	let hp_key = Rc::clone(&hist_pos);
	let draft_key = Rc::clone(&saved_draft);
	ui.on(input_node, EventKind::KeyDown, move |app: &mut Tern, ev| {
		let Some(key_ev) = ev.as_key() else {
			return;
		};
		match key_ev.key {
			Key::Enter if !key_ev.mods.shift => {
				ev.stop();
				ev.prevent();
				hp_key.set(None);
				draft_key.borrow_mut().clear();
				execute_repl(app, id, input_node);
			},
			Key::Up => {
				ev.stop();
				ev.prevent();
				cycle_history(app, id, input_node, &hp_key, &draft_key, true);
			},
			Key::Down => {
				ev.stop();
				ev.prevent();
				cycle_history(app, id, input_node, &hp_key, &draft_key, false);
			},
			Key::Escape => {
				ev.stop();
				ev.prevent();
				if let Some(view) = app.stage.disasm(id) {
					app.ui.focus(view.root);
				}
			},
			_ => {
				// Prevent bare single-key disasm hotkeys while typing in the REPL.
				if !key_ev.mods.primary && !key_ev.mods.alt && !key_ev.mods.secondary {
					ev.stop();
				}
			},
		}
	});

	let hp_run = Rc::clone(&hist_pos);
	let draft_run = Rc::clone(&saved_draft);
	ui.on(r.run_btn, EventKind::Click, move |app: &mut Tern, _| {
		hp_run.set(None);
		draft_run.borrow_mut().clear();
		execute_repl(app, id, input_node);
	});

	ui.on(r.clear_btn, EventKind::Click, move |app: &mut Tern, _| {
		let tab = app
			.session
			.pane(id)
			.and_then(Pane::disasm)
			.map_or(DrawerTab::Repl, |b| b.drawer_tab);
		if let Some(view) = app.stage.disasm_mut(id) {
			match tab {
				DrawerTab::Repl => view.drawer.entries.clear(),
				DrawerTab::Log => view.drawer.logs.clear(),
				DrawerTab::Patches => return,
			}
			view.drawer.rev = view.drawer.rev.wrapping_add(1);
		}
		app.render();
	});

	ui.on(r.close_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::toggle_drawer(app, id, None);
	});

	state.root = Some(r.root);
	state.tabs = Some(r.tabs);
	state.body = Some(r.body);
	state.input_node = Some(r.input_node);
	state.rev = 1;
}

/// Focuses the Python REPL input if mounted.
pub fn focus_input(ui: &mut Ui<Tern>, view: &DisasmView) -> bool {
	let Some(input) = view.drawer.input_node else {
		return false;
	};
	ui.focus(input);
	true
}

/// Synchronizes the bottom drawer DOM against `view.drawer` and `block`.
pub fn sync(ui: &mut Ui<Tern>, view: &mut DisasmView, block: &DisasmBlock) {
	if !block.drawer_open {
		return;
	}
	let (Some(root), Some(tabs), Some(body)) =
		(view.drawer.root, view.drawer.tabs, view.drawer.body)
	else {
		return;
	};

	let sig = stencil_hash::hash((
		view.drawer.rev,
		block.drawer_tab as u8,
		view.drawer.entries.len(),
		view.drawer.logs.len(),
		view.drawer.patches.len(),
		matches!(view.phase, BackendPhase::Ready),
		view.meta.capabilities.python_repl,
	));
	if sig == view.drawer.rendered_rev {
		return;
	}
	view.drawer.rendered_rev = sig;

	let id = view.id;

	// Show the REPL command bar (child 2 of root) only on the Python REPL tab.
	let children = ui.children(root).to_vec();
	if children.len() >= 3 {
		let hide_bar = block.drawer_tab != DrawerTab::Repl;
		ui.set_attr(children[2], "hidden", hide_bar);
		ui.toggle_class(children[2], "hidden", hide_bar);
	}

	render_tabs(ui, tabs, view, block, id);

	ui.clear_children(body);
	match block.drawer_tab {
		DrawerTab::Repl => render_repl(ui, body, view),
		DrawerTab::Log => render_log(ui, body, view),
		DrawerTab::Patches => render_patches(ui, body, view, id),
	}
}

fn render_tabs(ui: &mut Ui<Tern>, tabs: NodeId, view: &DisasmView, block: &DisasmBlock, id: u64) {
	ui.clear_children(tabs);

	let specs = [
		(DrawerTab::Repl, String::from("Python REPL")),
		(DrawerTab::Log, String::from("Output Log")),
		(DrawerTab::Patches, format!("Patched Bytes ({})", view.drawer.patches.len())),
	];

	for (tab, label) in specs {
		let is_on = tab == block.drawer_tab;
		let btn = ui!(ui, tabs =>
			<button class="da-drawer-tab" class:on={is_on} role="tab">{label}</button>
		)
		.root;
		ui.on(btn, EventKind::Click, move |app: &mut Tern, _| {
			if let Some(pane) = app.session.pane_mut(id)
				&& let Some(b) = pane.disasm_mut()
			{
				b.drawer_tab = tab;
				b.drawer_open = true;
			}
			if let Some(view) = app.stage.disasm_mut(id) {
				view.drawer.rev = view.drawer.rev.wrapping_add(1);
			}
			app.render();
		});
	}
}

fn render_repl(ui: &mut Ui<Tern>, body: NodeId, view: &DisasmView) {
	if view.drawer.entries.is_empty() {
		let hint = if view.phase != BackendPhase::Ready {
			"Waiting for backend worker before Python REPL commands can execute."
		} else if !view.meta.capabilities.python_repl {
			"Active backend does not expose a live Python REPL."
		} else {
			"Run Python expressions directly inside the live backend session. Use ↑/↓ for history."
		};
		ui!(ui, body =>
			<div class="da-drawer-empty">{hint}</div>
		);
		return;
	}

	let mut last_node: Option<NodeId> = None;
	for entry in &view.drawer.entries {
		let r = ui!(ui, body =>
			<div class="da-repl-entry">
				<div class="da-repl-code da-mono da-sel">
					<span class="da-repl-ps">{">>> "}</span>
					<span>{entry.code.clone()}</span>
				</div>
				<div ref=out_slot/>
			</div>
		);
		if !entry.output.is_empty() {
			ui!(ui, r.out_slot =>
				<pre class="da-repl-out da-mono da-sel">{entry.output.clone()}</pre>
			);
		}
		if let Some(val) = &entry.value {
			ui!(ui, r.out_slot =>
				<div class="da-repl-val da-mono da-sel">
					<span class="da-repl-arrow">{"=> "}</span>
					<span>{val.clone()}</span>
				</div>
			);
		}
		if let Some(err) = &entry.error {
			ui!(ui, r.out_slot =>
				<pre class="da-repl-err da-mono da-sel">{err.clone()}</pre>
			);
		}
		last_node = Some(r.root);
	}

	if let Some(last) = last_node {
		ui.scroll_into_view_within(last, body, ScrollBlock::End);
	}
}

fn render_log(ui: &mut Ui<Tern>, body: NodeId, view: &DisasmView) {
	if view.drawer.logs.is_empty() {
		ui!(ui, body =>
			<div class="da-drawer-empty">{"No log entries yet."}</div>
		);
		return;
	}

	let mut last_node: Option<NodeId> = None;
	for line in &view.drawer.logs {
		let is_err = line.starts_with("Error:") || line.contains("exited");
		let is_warn = !is_err && (line.contains("fallback") || line.contains("Fallback"));
		let is_ok = !is_err
			&& !is_warn
			&& (line.contains("ready") || line.contains("Saved") || line.contains("Auto-saved"));
		let node = ui!(ui, body =>
			<div class="da-log-line da-mono da-sel" class:is-err={is_err} class:is-warn={is_warn} class:is-ok={is_ok}>
				{line.clone()}
			</div>
		)
		.root;
		last_node = Some(node);
	}

	if let Some(last) = last_node {
		ui.scroll_into_view_within(last, body, ScrollBlock::End);
	}
}

fn render_patches(ui: &mut Ui<Tern>, body: NodeId, view: &DisasmView, id: u64) {
	if view.drawer.patches.is_empty() {
		ui!(ui, body =>
			<div class="da-drawer-empty">{"No patched bytes recorded in this database."}</div>
		);
		return;
	}

	let tbl = ui!(ui, body =>
		<div class="da-patch-tbl">
			<div class="da-patch-row da-patch-hdr">
				<span class="da-patch-ea">{"EA"}</span>
				<span class="da-patch-byte">{"Original"}</span>
				<span class="da-patch-byte">{"Patched"}</span>
				<span class="da-patch-act">{"Action"}</span>
			</div>
		</div>
	)
	.root;

	for patch in &view.drawer.patches {
		let ea = patch.ea;
		let orig = patch.original;
		let patched = patch.patched;
		let r = ui!(ui, tbl =>
			<div class="da-patch-row" title={format!("Jump to {}", view.fmt_ea(ea))}>
				<span class="da-patch-ea da-mono">{view.fmt_ea(ea)}</span>
				<span class="da-patch-byte da-mono">{format!("0x{orig:02x}")}</span>
				<span class="da-patch-byte da-mono da-patch-new">{format!("0x{patched:02x}")}</span>
				<span class="da-patch-act">
					<button ref=revert_btn class="btn sm quiet" title="Revert byte to original value">
						<i:revert/><span>{"Revert"}</span>
					</button>
				</span>
			</div>
		);
		ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, ea);
		});
		ui.on(r.revert_btn, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			super::submit_op(
				app,
				id,
				DisasmOp::PatchBytes { ea, bytes: vec![orig] },
				PendingKind::Mutation,
			);
		});
	}
}

fn execute_repl(app: &mut Tern, id: u64, input_node: NodeId) {
	let code = app.ui.input_value(input_node).trim().to_owned();
	if code.is_empty() {
		return;
	}
	app.ui.set_input_value(input_node, "");

	let ready = if let Some(view) = app.stage.disasm_mut(id) {
		view.drawer.input.clear();
		if view.drawer.history.last().is_none_or(|prev| prev != &code) {
			view.drawer.history.push(code.clone());
		}
		if view.phase != BackendPhase::Ready {
			view.drawer.entries.push(ReplEntry {
				code:   code.clone(),
				output: String::new(),
				value:  None,
				error:  Some(String::from("Backend worker is not ready yet.")),
			});
			view.drawer.rev = view.drawer.rev.wrapping_add(1);
			false
		} else {
			true
		}
	} else {
		return;
	};

	if ready {
		super::submit_op(app, id, DisasmOp::Exec { code: code.clone() }, PendingKind::ReplExec {
			code,
		});
	}
	app.render();
}

fn cycle_history(
	app: &mut Tern,
	id: u64,
	input_node: NodeId,
	hist_pos: &Cell<Option<usize>>,
	saved_draft: &RefCell<String>,
	up: bool,
) {
	let next_val = {
		let Some(view) = app.stage.disasm_mut(id) else {
			return;
		};
		let len = view.drawer.history.len();
		if len == 0 {
			return;
		}
		let current_text = app.ui.input_value(input_node).to_owned();
		let val = if up {
			let idx = match hist_pos.get() {
				None => {
					*saved_draft.borrow_mut() = current_text;
					len - 1
				},
				Some(cur) => cur.saturating_sub(1),
			};
			hist_pos.set(Some(idx));
			view.drawer.history[idx].clone()
		} else {
			match hist_pos.get() {
				None => return,
				Some(cur) if cur + 1 < len => {
					let idx = cur + 1;
					hist_pos.set(Some(idx));
					view.drawer.history[idx].clone()
				},
				Some(_) => {
					hist_pos.set(None);
					saved_draft.borrow().clone()
				},
			}
		};
		view.drawer.input = val.clone();
		val
	};
	app.ui.set_input_value(input_node, &next_val);
}
