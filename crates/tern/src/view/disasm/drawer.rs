//! Bottom collapsible drawer for `DisasmBlock`: Python REPL (with Run Script
//! `Alt+F7`), Output Log, Patched Bytes manager (with Apply to File & Revert
//! All), Expression Calculator (`?`), and Navigation & Undo History.

use std::{
	cell::{Cell, RefCell},
	rc::Rc,
};

use stencil_disasm::{DisasmOp, ExportKind, static_eval_expr};
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, Key, NodeId, ScrollBlock, Ui, ui};

use super::{ActiveModal, BackendPhase, DisasmView, DrawerState, PendingKind, ReplEntry};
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
				<div ref=acts class="da-drawer-acts">
					<button ref=script_btn class="da-ic-btn da-drawer-ic" title="Run Python/IDC script file (Alt+F7)"
						aria-label="Run Script">
						<i:play/>
					</button>
					<button ref=clear_btn class="da-ic-btn da-drawer-ic" title="Clear active drawer tab"
						aria-label="Clear">
						<i:trash/>
					</button>
					<button ref=close_btn class="da-ic-btn da-drawer-ic" title="Close drawer (⌘J)"
						aria-label="Close drawer">
						<i:x/>
					</button>
				</div>
			</header>
			<div ref=body class="da-drawer-body"/>
			<div ref=repl_bar class="da-repl-bar">
				<span class="da-repl-ps da-mono">{">>>"}</span>
				<input ref=input_node class="da-repl-input da-mono" autocomplete="off" spellcheck="false"
					placeholder="Python snippet (idaapi / bv / currentProgram)…"/>
				<button ref=run_btn class="da-insp-link da-repl-run" title="Run Python snippet (Enter)">{"Run"}</button>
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

	ui.on(r.script_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::open_modal(app, id, ActiveModal::RunScript { path: String::new() });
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
				DrawerTab::Calculator => {
					view.calc_history.clear();
					view.calc_result = None;
				},
				DrawerTab::History => {
					view.nav_history_log.clear();
					view.undo_history.clear();
				},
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
		(
			view.drawer.rev,
			block.drawer_tab as u8,
			view.drawer.entries.len(),
			view.drawer.logs.len(),
			view.drawer.patches.len(),
			matches!(view.phase, BackendPhase::Ready),
			view.meta.capabilities.python_repl,
		),
		(
			&view.calc_expr,
			view
				.calc_result
				.as_ref()
				.map(|r| (r.ok, r.value, r.hex.as_str(), r.error.as_deref())),
			view.calc_history.len(),
			view.nav_history_log.len(),
			view.undo_history.len(),
			view.cursor_ea,
		),
	));
	if sig == view.drawer.rendered_rev {
		return;
	}
	view.drawer.rendered_rev = sig;

	let id = view.id;

	// Show Run Script button (child 0 of header acts) only on REPL tab, and
	// show the REPL command bar (child 2 of root) only on REPL tab.
	let children = ui.children(root).to_vec();
	if let Some(&head) = children.first() {
		let head_children = ui.children(head).to_vec();
		if let Some(&acts) = head_children.get(1) {
			let act_children = ui.children(acts).to_vec();
			if let Some(&script_btn) = act_children.first() {
				let hide_script = block.drawer_tab != DrawerTab::Repl;
				ui.set_attr(script_btn, "hidden", hide_script);
				ui.toggle_class(script_btn, "hidden", hide_script);
			}
			if let Some(&clear_btn) = act_children.get(1) {
				let hide_clear = block.drawer_tab == DrawerTab::Patches;
				ui.set_attr(clear_btn, "hidden", hide_clear);
				ui.toggle_class(clear_btn, "hidden", hide_clear);
			}
		}
	}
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
		DrawerTab::Calculator => render_calculator(ui, body, view, id),
		DrawerTab::History => render_history(ui, body, view, id),
	}
}

fn render_tabs(ui: &mut Ui<Tern>, tabs: NodeId, view: &DisasmView, block: &DisasmBlock, id: u64) {
	ui.clear_children(tabs);

	let patch_cnt = view.drawer.patches.len();
	let hist_cnt = view.nav_history_log.len() + view.undo_history.len();
	let specs: [(DrawerTab, &'static str, Option<usize>); 5] = [
		(DrawerTab::Repl, "REPL", None),
		(DrawerTab::Log, "Output", None),
		(DrawerTab::Patches, "Patches", (patch_cnt > 0).then_some(patch_cnt)),
		(DrawerTab::Calculator, "Calculator", None),
		(DrawerTab::History, "History", (hist_cnt > 0).then_some(hist_cnt)),
	];

	for (tab, label, count) in specs {
		let is_on = tab == block.drawer_tab;
		let r = ui!(ui, tabs =>
			<button class="da-drawer-tab" class:on={is_on} role="tab">
				<span class="da-drawer-tab-lbl">{label}</span>
			</button>
		);
		if let Some(n) = count {
			ui!(ui, r.root => <span class="da-drawer-tab-cnt">{n.to_string()}</span>);
		}
		ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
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
			"Run Python expressions directly inside the live backend session. Use ↑/↓ for history or \
			 Alt+F7 to run a script file."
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
	let has_patches = !view.drawer.patches.is_empty();
	let count = view.drawer.patches.len();
	let count_lbl = if count == 1 {
		String::from("1 patched byte")
	} else {
		format!("{count} patched bytes")
	};
	let bar = ui!(ui, body =>
		<div class="da-drawer-subbar">
			<span class="da-types-bar-lbl">{count_lbl}</span>
			<div ref=acts class="da-insp-head-acts">
				<button ref=apply_btn class="da-insp-link" title="Write patched executable to disk">
					{"Apply to File…"}
				</button>
			</div>
		</div>
	);
	ui.on(bar.apply_btn, EventKind::Click, move |app: &mut Tern, _| {
		let path = super::default_export_path(app, id, ExportKind::PatchedExe);
		super::open_modal(app, id, ActiveModal::ExportFile { kind: ExportKind::PatchedExe, path });
	});

	if has_patches {
		let revert_all_btn = ui!(ui, bar.acts =>
			<button class="da-insp-link" title="Revert all patched bytes to their original values">
				<i:revert/><span>{"Revert All"}</span>
			</button>
		)
		.root;
		ui.on(revert_all_btn, EventKind::Click, move |app: &mut Tern, _| {
			revert_all_patches(app, id);
		});
	}

	if !has_patches {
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
					<button ref=revert_btn class="da-insp-link" title="Revert byte to original value">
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
			super::submit_op(app, id, DisasmOp::RevertPatch { ea, size: 1 }, PendingKind::Mutation);
		});
	}
}

fn revert_all_patches(app: &mut Tern, id: u64) {
	let mut eas: Vec<u64> = app
		.stage
		.disasm(id)
		.map(|v| v.drawer.patches.iter().map(|p| p.ea).collect())
		.unwrap_or_default();
	if eas.is_empty() {
		return;
	}
	eas.sort_unstable();
	eas.dedup();

	// Merge contiguous byte EAs into compact RevertPatch ranges.
	let mut runs: Vec<(u64, u32)> = Vec::new();
	for ea in eas {
		if let Some((start, len)) = runs.last_mut()
			&& start.saturating_add(u64::from(*len)) == ea
			&& *len < u32::MAX
		{
			*len += 1;
		} else {
			runs.push((ea, 1));
		}
	}
	for (ea, size) in runs {
		super::submit_op(app, id, DisasmOp::RevertPatch { ea, size }, PendingKind::Mutation);
	}
}

fn render_calculator(ui: &mut Ui<Tern>, body: NodeId, view: &DisasmView, id: u64) {
	let bar = ui!(ui, body =>
		<div class="da-calc-bar">
			<span class="da-repl-ps da-mono">{"?"}</span>
			<input ref=calc_in class="da-repl-input da-mono" autocomplete="off" spellcheck="false"
				placeholder="Expression (e.g. 0x401000 + 0x20, main + 8, (1 << 16) - 1)…"/>
			<button ref=eval_btn class="da-insp-link" title="Evaluate expression (Enter)">{"Eval"}</button>
		</div>
	);
	let calc_in = bar.calc_in;
	ui.set_input_value(calc_in, &view.calc_expr);

	ui.on(calc_in, EventKind::KeyDown, move |app: &mut Tern, ev| {
		let Some(key_ev) = ev.as_key() else {
			return;
		};
		match key_ev.key {
			Key::Enter => {
				ev.stop();
				ev.prevent();
				let expr = app.ui.input_value(calc_in).to_owned();
				submit_calculator_expr(app, id, expr);
			},
			Key::Escape => {
				ev.stop();
				ev.prevent();
				if let Some(v) = app.stage.disasm(id) {
					app.ui.focus(v.root);
				}
			},
			_ => {
				if !key_ev.mods.primary && !key_ev.mods.alt && !key_ev.mods.secondary {
					ev.stop();
				}
			},
		}
	});
	ui.on(bar.eval_btn, EventKind::Click, move |app: &mut Tern, _| {
		let expr = app.ui.input_value(calc_in).to_owned();
		submit_calculator_expr(app, id, expr);
	});

	if let Some(res) = &view.calc_result {
		if res.ok {
			let tbl = ui!(ui, body => <div class="da-calc-tbl"/>).root;
			if !res.hex.is_empty() {
				push_calc_row(ui, tbl, "Hex", &res.hex);
			}
			if !res.dec.is_empty() {
				push_calc_row(ui, tbl, "u64", &res.dec);
			}
			if let Some(s) = res.signed {
				push_calc_row(ui, tbl, "i64", &s.to_string());
			}
			if !res.bin.is_empty() {
				push_calc_row(ui, tbl, "Bin", &res.bin);
			}
			if !res.oct.is_empty() {
				push_calc_row(ui, tbl, "Oct", &res.oct);
			}
			if !res.ascii.is_empty() {
				push_calc_row(ui, tbl, "ASCII", &res.ascii);
			}
			if let Some(sym) = res.symbol.as_deref().filter(|s| !s.is_empty()) {
				push_calc_row(ui, tbl, "Symbol", sym);
			}
			if let Some(addr) = res.value {
				let in_range = addr != 0
					&& (view.meta.max_ea == 0 || (addr >= view.meta.min_ea && addr < view.meta.max_ea));
				if in_range {
					let jump_lbl = format!("Jump to {}", view.fmt_ea(addr));
					let jmp_btn = ui!(ui, body =>
						<button class="da-insp-link da-calc-jmp" title="Jump disassembler cursor to computed address">
							<i:arrow-right/><span>{jump_lbl}</span>
						</button>
					)
					.root;
					ui.on(jmp_btn, EventKind::Click, move |app: &mut Tern, _| {
						super::jump_to(app, id, addr);
					});
				}
			}
		} else if let Some(err) = &res.error {
			ui!(ui, body =>
				<pre class="da-repl-err da-mono da-sel">{err.clone()}</pre>
			);
		}
	} else {
		ui!(ui, body =>
			<div class="da-drawer-empty">{"Evaluate arithmetic, bitwise, or symbol expressions (?, e.g. main + 0x20)."}</div>
		);
	}

	if !view.calc_history.is_empty() {
		ui!(ui, body => <div class="da-insp-sub">{"Recent Expressions"}</div>);
		let list = ui!(ui, body => <div class="da-lvar-list"/>).root;
		for (expr, summary) in view.calc_history.iter().rev().take(20) {
			let r = ui!(ui, list =>
				<div class="da-lvar-row" title={format!("Re-evaluate: {expr}")}>
					<span class="da-lvar-name da-mono">{expr.clone()}</span>
					<span class="da-lvar-loc da-mono">{summary.clone()}</span>
				</div>
			);
			let expr_owned = expr.clone();
			ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
				submit_calculator_expr(app, id, expr_owned.clone());
			});
		}
	}
}

fn push_calc_row(ui: &mut Ui<Tern>, tbl: NodeId, label: &str, value: &str) {
	let val_owned = value.to_owned();
	let lbl_owned = label.to_owned();
	let row = ui!(ui, tbl =>
		<div class="da-calc-item" title={format!("Click to copy {label}: {value}")}>
			<span class="da-calc-k">{label.to_owned()}</span>
			<span class="da-calc-v da-mono da-sel">{value.to_owned()}</span>
		</div>
	)
	.root;
	ui.on(row, EventKind::Click, move |app: &mut Tern, _| {
		super::menus::copy_text(app, &val_owned, &lbl_owned);
	});
}

fn submit_calculator_expr(app: &mut Tern, id: u64, expr: String) {
	let trimmed = expr.trim().to_owned();
	if trimmed.is_empty() {
		return;
	}
	let is_ready = app
		.stage
		.disasm(id)
		.is_some_and(|v| v.phase == BackendPhase::Ready);
	if is_ready {
		super::eval_calculator(app, id, trimmed);
		return;
	}
	// Tier-0 static fallback evaluation when backend is not connected.
	if let Some(view) = app.stage.disasm_mut(id) {
		view.calc_expr = trimmed.clone();
		let ea = (view.cursor_ea != 0).then_some(view.cursor_ea);
		if let Some(snap) = &view.static_snap {
			let res = static_eval_expr(snap, &trimmed, ea);
			let summary = if res.ok {
				if res.dec.is_empty() {
					res.hex.clone()
				} else {
					format!("{} ({})", res.hex, res.dec)
				}
			} else {
				res.error
					.clone()
					.unwrap_or_else(|| String::from("Evaluation error"))
			};
			view.calc_history.push((trimmed, summary));
			if view.calc_history.len() > 100 {
				view.calc_history.drain(0..25);
			}
			view.calc_result = Some(res);
			view.drawer.rev = view.drawer.rev.wrapping_add(1);
		}
	}
	app.render();
}

fn render_history(ui: &mut Ui<Tern>, body: NodeId, view: &DisasmView, id: u64) {
	let grid = ui!(ui, body => <div class="da-hist-grid"/>).root;

	// Column 1: Navigation History
	let nav_sec = ui!(ui, grid =>
		<section class="da-drawer-sec">
			<div class="da-insp-head">
				<span class="da-insp-head-lbl">
					<span>{"Navigation"}</span>
					<span class="da-insp-cnt">{view.nav_history_log.len().to_string()}</span>
				</span>
				<div class="da-insp-head-acts">
					<button ref=back_btn class="da-insp-link" title="Navigate back (Esc / ⌘[)">{"Back"}</button>
					<button ref=fwd_btn class="da-insp-link" title="Navigate forward (⌘])">{"Forward"}</button>
				</div>
			</div>
			<div ref=nav_list class="da-lvar-list"/>
		</section>
	);
	ui.on(nav_sec.back_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::nav_back(app, id);
	});
	ui.on(nav_sec.fwd_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::nav_forward(app, id);
	});

	if view.nav_history_log.is_empty() {
		ui!(ui, nav_sec.nav_list =>
			<div class="da-insp-muted">{"No navigation history recorded yet."}</div>
		);
	} else {
		for (ea, label) in view.nav_history_log.iter().rev().take(64) {
			let target_ea = *ea;
			let ea_str = view.fmt_ea(target_ea);
			let is_cur = view.cursor_ea == target_ea;
			let row = ui!(ui, nav_sec.nav_list =>
				<div class="da-lvar-row" class:on={is_cur} title={format!("Jump to {label} ({ea_str})")}>
					<span class="da-xref-ea da-mono">{ea_str}</span>
					<span class="da-lvar-name">{label.clone()}</span>
				</div>
			)
			.root;
			ui.on(row, EventKind::Click, move |app: &mut Tern, _| {
				super::jump_to(app, id, target_ea);
			});
		}
	}

	// Column 2: Recent Mutations / Undo Log
	let undo_sec = ui!(ui, grid =>
		<section class="da-drawer-sec">
			<div class="da-insp-head">
				<span class="da-insp-head-lbl">
					<span>{"Undo Log"}</span>
					<span class="da-insp-cnt">{view.undo_history.len().to_string()}</span>
				</span>
				<div class="da-insp-head-acts">
					<button ref=undo_btn class="da-insp-link" title="Undo last database mutation (⌘Z)">
						<i:undo/><span>{"Undo"}</span>
					</button>
					<button ref=redo_btn class="da-insp-link" title="Redo undone mutation (⇧⌘Z)">
						<i:redo/><span>{"Redo"}</span>
					</button>
				</div>
			</div>
			<div ref=undo_list class="da-lvar-list"/>
		</section>
	);
	ui.on(undo_sec.undo_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::undo(app, id);
	});
	ui.on(undo_sec.redo_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::redo(app, id);
	});

	if view.undo_history.is_empty() {
		ui!(ui, undo_sec.undo_list =>
			<div class="da-insp-muted">{"No database mutations recorded in this session."}</div>
		);
	} else {
		for (idx, summary) in view.undo_history.iter().rev().take(64).enumerate() {
			let step_num = view.undo_history.len().saturating_sub(idx);
			ui!(ui, undo_sec.undo_list =>
				<div class="da-lvar-row">
					<span class="da-insp-cnt">{format!("#{step_num}")}</span>
					<span class="da-lvar-name da-sel">{summary.clone()}</span>
				</div>
			);
		}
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
