//! Synchronized Pseudocode / Decompiler view for `DisasmBlock`.
//!
//! Renders tokenized C / IL lines (`Pseudocode`, `Microcode`, `HLIL`, `MLIL`,
//! `LLIL`, `Decompiler`) in `--mono` with bidirectional EA synchronization
//! (`Disasm <-> Pseudocode`), same-identifier highlighting across surfaces,
//! double-click jump to callees/globals, and quick local variable rename (`N`)
//! / retype (`Y`).

use stencil_disasm::{DecompiledFunc, DisasmOp, TokenKind};
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, Key, NodeId, PointerButton, ScrollBlock, Ui, ui};

use super::{ActiveModal, BackendPhase, DisasmView, PendingKind, PseudoState};
use crate::{
	session::{
		Pane,
		disasm::{DisasmBlock, PrimaryMode},
	},
	view::Tern,
};

/// Mounts the Pseudocode container inside `parent` and records DOM handles on
/// `state`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64, state: &mut PseudoState) {
	let r = ui!(ui, parent =>
		<section class="da-pseudo" tabindex="0" aria-label="Pseudocode">
			<header ref=head class="da-pseudo-head"/>
			<div ref=body class="da-pseudo-body"/>
		</section>
	);

	ui.on(r.root, EventKind::KeyDown, move |app: &mut Tern, ev| {
		let Some(key_ev) = ev.as_key() else {
			return;
		};
		if key_ev.mods.primary || key_ev.mods.alt || key_ev.mods.secondary {
			return;
		}
		match key_ev.key.lowercase() {
			Key::Char('n') => {
				if open_rename_for_selection(app, id) {
					ev.stop();
					ev.prevent();
				}
			},
			Key::Char('y') => {
				if open_retype_for_function(app, id) {
					ev.stop();
					ev.prevent();
				}
			},
			_ => {},
		}
	});

	state.root = Some(r.root);
	state.head = Some(r.head);
	state.body = Some(r.body);
	state.rev = 1;
}

/// Recomputes `pseudo.synced_lines` for effective address `ea`.
///
/// Prefers exact spans in `func.ea_map` and falls back to `func.lines` whose
/// primary `line.ea` matches `ea`.
pub fn update_synced_lines(pseudo: &mut PseudoState, ea: u64) {
	pseudo.synced_lines.clear();
	let Some(func) = &pseudo.func else {
		return;
	};
	for span in &func.ea_map {
		if span.ea == ea {
			pseudo.synced_lines.insert(span.line);
		}
	}
	if pseudo.synced_lines.is_empty() {
		for line in &func.lines {
			if line.ea == Some(ea) {
				pseudo.synced_lines.insert(line.line);
			}
		}
	}
}

/// Synchronizes the Pseudocode DOM against `view.pseudo` and `block`.
pub fn sync(ui: &mut Ui<Tern>, view: &mut DisasmView, block: &DisasmBlock) {
	let (Some(head), Some(body)) = (view.pseudo.head, view.pseudo.body) else {
		return;
	};
	let sig = stencil_hash::hash((
		view.pseudo.rev,
		view.pseudo.loading_ea,
		view.current_func_ea,
		view.pseudo.func.is_none().then_some(view.cursor_ea),
		&block.il_level,
		&view.meta.capabilities.il_levels,
		block.mode as u8,
		block.split_open,
		matches!(view.phase, BackendPhase::Ready),
	));
	if sig == view.pseudo.rendered_rev {
		return;
	}
	view.pseudo.rendered_rev = sig;

	let id = view.id;
	render_header(ui, head, view, block, id);
	render_body(ui, body, view, block, id);
}

fn render_header(ui: &mut Ui<Tern>, head: NodeId, view: &DisasmView, block: &DisasmBlock, id: u64) {
	ui.clear_children(head);

	let (title_text, title_tip) = if let Some(func) = &view.pseudo.func {
		let label = if !func.signature.is_empty() {
			func.signature.clone()
		} else if !func.func_name.is_empty() {
			func.func_name.clone()
		} else {
			view.fmt_ea(func.func_ea)
		};
		let tip = if !func.signature.is_empty() {
			func.signature.clone()
		} else {
			label.clone()
		};
		(label, tip)
	} else if let Some(ea) = view.pseudo.loading_ea {
		let msg = format!("Decompiling {}…", view.fmt_ea(ea));
		(msg.clone(), msg)
	} else {
		(String::from("Pseudocode"), String::from("Synchronized Pseudocode"))
	};

	let target_fea = view
		.pseudo
		.func
		.as_ref()
		.map(|f| f.func_ea)
		.or(view.current_func_ea)
		.unwrap_or(view.cursor_ea);

	ui!(ui, head =>
		<div class="da-pseudo-title-wrap">
			<span class="da-pseudo-title" title={title_tip}>{title_text}</span>
		</div>
	);
	let in_split = block.split_open && block.mode != PrimaryMode::Pseudo;
	let r = ui!(ui, head =>
		<div class="da-pseudo-controls">
			<div ref=pills class="da-il-pills"/>
			<button ref=refresh_btn class="btn sm quiet da-pseudo-refresh" title="Refresh decompilation" aria-label="Refresh decompilation">
				<i:refresh/>
			</button>
			<button
				ref=only_btn
				class="btn sm quiet da-pane-act"
				class:hidden={!in_split}
				title="Maximize Pseudocode view"
			>{"Only Pseudo"}</button>
			<button
				ref=swap_btn
				class="btn sm quiet da-pane-act"
				class:hidden={!in_split}
				title="Swap split panes"
			>{"Swap ⇄"}</button>
			<button
				ref=close_btn
				class="btn sm quiet da-pane-act"
				class:hidden={!in_split}
				title="Close split view"
			>{"Close ×"}</button>
		</div>
	);

	ui.on(r.only_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::maximize_view(app, id, PrimaryMode::Pseudo);
	});
	ui.on(r.swap_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::swap_panes(app, id);
	});
	ui.on(r.close_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::close_split(app, id);
	});

	// IL level switcher pills (e.g. Pseudocode/Microcode, HLIL/MLIL/LLIL,
	// Decompiler)
	let active_il = view
		.pseudo
		.func
		.as_ref()
		.map(|f| f.il_level.as_str())
		.filter(|s| !s.is_empty())
		.or(block.il_level.as_deref())
		.or_else(|| view.meta.capabilities.il_levels.first().map(String::as_str))
		.unwrap_or("");

	for level in &view.meta.capabilities.il_levels {
		let is_on = level.eq_ignore_ascii_case(active_il);
		let label = format_il_label(level);
		let lvl_owned = level.clone();
		let pill = ui!(ui, r.pills =>
			<button class="da-il-pill" class:on={is_on} title={format!("Switch to {label}")}>{label}</button>
		)
		.root;
		ui.on(pill, EventKind::Click, move |app: &mut Tern, _| {
			if let Some(pane) = app.session.pane_mut(id)
				&& let Some(b) = pane.disasm_mut()
			{
				b.il_level = Some(lvl_owned.clone());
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
				.unwrap_or(target_fea);
			if fea != 0 {
				super::request_decompile(app, id, fea, Some(lvl_owned.clone()));
				app.render();
			}
		});
	}

	ui.on(r.refresh_btn, EventKind::Click, move |app: &mut Tern, _| {
		let il = app
			.session
			.pane(id)
			.and_then(Pane::disasm)
			.and_then(|b| b.il_level.clone());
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
			.unwrap_or(target_fea);
		if fea != 0 {
			super::request_decompile(app, id, fea, il);
			app.render();
		}
	});
}

fn render_body(ui: &mut Ui<Tern>, body: NodeId, view: &DisasmView, block: &DisasmBlock, id: u64) {
	ui.clear_children(body);

	if let Some(loading_ea) = view.pseudo.loading_ea {
		let msg = format!("Decompiling {}…", view.fmt_ea(loading_ea));
		ui!(ui, body =>
			<div class="da-pseudo-empty">
				<span class="da-spinner"/>
				<span class="da-pseudo-empty-msg">{msg}</span>
			</div>
		);
		return;
	}

	let Some(func) = &view.pseudo.func else {
		render_empty(ui, body, view, block, id);
		return;
	};

	if let Some(notice) = func.notice.as_deref().filter(|s| !s.is_empty()) {
		ui!(ui, body =>
			<div class="da-pseudo-notice" role="status">
				<span class="da-pseudo-notice-ico"><i:info/></span>
				<span class="da-pseudo-notice-txt">{notice.to_owned()}</span>
			</div>
		);
	}

	if func.lines.is_empty() {
		ui!(ui, body =>
			<div class="da-pseudo-empty">
				<span class="da-pseudo-empty-msg">{"No pseudocode lines returned for this function."}</span>
			</div>
		);
		return;
	}

	let code = ui!(ui, body => <div class="da-pseudo-code"/>).root;
	let func_ea = func.func_ea;
	let mut first_synced: Option<NodeId> = None;

	for line in &func.lines {
		let line_no = line.line;
		let line_ea = resolve_line_ea(func, line_no, line.ea);
		let ea_for_menu = line_ea.unwrap_or(func_ea);
		let is_sync = view.pseudo.synced_lines.contains(&line_no);
		let is_active = view.pseudo.active_line == Some(line_no);

		let row = ui!(ui, code =>
			<div class="da-pseudo-line" class:is-sync={is_sync} class:is-active={is_active}>
				<span class="da-pseudo-ln">{format!("{:>4}", line_no + 1)}</span>
				<span ref=tokens class="da-pseudo-tokens"/>
			</div>
		);
		if is_sync && first_synced.is_none() {
			first_synced = Some(row.root);
		}

		for tok in &line.tokens {
			let is_hl = tok
				.ident
				.as_deref()
				.is_some_and(|i| view.pseudo.highlight.as_deref() == Some(i));
			let is_link = tok.target.is_some();
			let tk_cls = token_class(tok.kind);

			let span = ui!(ui, row.tokens =>
				<span class="da-tk" class={tk_cls} class:is-hl={is_hl} class:is-link={is_link}>
					{tok.text.clone()}
				</span>
			)
			.root;

			let ident = tok.ident.clone();
			let target = tok.target;
			let kind = tok.kind;
			let tok_text = tok.text.clone();

			if let Some(ident_key) = ident {
				ui.on(span, EventKind::Click, move |app: &mut Tern, _| {
					let next = app
						.stage
						.disasm(id)
						.and_then(|v| v.pseudo.highlight.as_deref())
						.is_none_or(|cur| cur != ident_key)
						.then(|| ident_key.clone());
					super::set_highlight(app, id, next);
				});
			}
			if let Some(target_ea) = target {
				ui.on(span, EventKind::DblClick, move |app: &mut Tern, ev| {
					ev.stop();
					super::jump_to(app, id, target_ea);
				});
			}
			if !tok_text.trim().is_empty() {
				ui.on(span, EventKind::PointerDown, move |app: &mut Tern, ev| {
					if ev.button != PointerButton::Secondary {
						return;
					}
					ev.stop();
					ev.prevent();
					if let Some(v) = app.stage.disasm_mut(id) {
						v.pseudo.active_line = Some(line_no);
						v.pseudo.rev = v.pseudo.rev.wrapping_add(1);
					}
					if let Some(ea) = line_ea {
						super::sync_ea(app, id, ea);
					}
					super::menus::pseudo_line(
						app,
						id,
						ev.x,
						ev.y,
						ea_for_menu,
						Some(tok_text.as_str()),
						Some(kind),
						target,
					);
				});
			}
		}

		ui.on(row.root, EventKind::Click, move |app: &mut Tern, _| {
			if let Some(v) = app.stage.disasm_mut(id) {
				v.pseudo.active_line = Some(line_no);
				v.pseudo.rev = v.pseudo.rev.wrapping_add(1);
			}
			if let Some(ea) = line_ea {
				super::sync_ea(app, id, ea);
			} else {
				app.render();
			}
		});

		ui.on(row.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.stop();
			ev.prevent();
			if let Some(v) = app.stage.disasm_mut(id) {
				v.pseudo.active_line = Some(line_no);
				v.pseudo.rev = v.pseudo.rev.wrapping_add(1);
			}
			if let Some(ea) = line_ea {
				super::sync_ea(app, id, ea);
			}
			super::menus::pseudo_line(app, id, ev.x, ev.y, ea_for_menu, None, None, None);
		});
	}

	if let Some(sync_node) = first_synced {
		ui.scroll_into_view_within(sync_node, body, ScrollBlock::Nearest);
	}
}

fn render_empty(ui: &mut Ui<Tern>, body: NodeId, view: &DisasmView, block: &DisasmBlock, id: u64) {
	match &view.phase {
		BackendPhase::Fallback(_) => {
			ui!(ui, body =>
				<div class="da-pseudo-empty">
					<span class="da-pseudo-empty-msg">
						{"Decompilation requires an active IDA, Ghidra, or Binary Ninja backend."}
					</span>
				</div>
			);
		},
		BackendPhase::Starting | BackendPhase::Working(_) => {
			ui!(ui, body =>
				<div class="da-pseudo-empty">
					<span class="da-spinner"/>
					<span class="da-pseudo-empty-msg">{"Waiting for backend analysis…"}</span>
				</div>
			);
		},
		BackendPhase::Ready => {
			if let Some(fea) = view.current_func_ea {
				let il = block.il_level.clone();
				let r = ui!(ui, body =>
					<div class="da-pseudo-empty">
						<span class="da-pseudo-empty-msg">
							{format!("Ready to decompile {}", view.fmt_ea(fea))}
						</span>
						<button ref=btn class="btn sm tint">{"Decompile"}</button>
					</div>
				);
				ui.on(r.btn, EventKind::Click, move |app: &mut Tern, _| {
					super::request_decompile(app, id, fea, il.clone());
					app.render();
				});
			} else if view.cursor_ea != 0 {
				let ea = view.cursor_ea;
				let ea_label = view.fmt_ea(ea);
				let il_create = block.il_level.clone();
				let il_decomp = block.il_level.clone();
				let r = ui!(ui, body =>
					<div class="da-pseudo-empty">
						<span class="da-pseudo-empty-msg">
							{format!("No function defined at {ea_label}.")}
						</span>
						<div class="da-pseudo-empty-acts">
							<button
								ref=create_btn
								class="btn sm tint"
								title="Create a function at the current address and decompile it (P)"
							>{format!("Create function at {ea_label} (P)")}</button>
							<button
								ref=decomp_btn
								class="btn sm quiet"
								title="Attempt decompilation at the current address"
							>{"Decompile at cursor"}</button>
						</div>
					</div>
				);
				ui.on(r.create_btn, EventKind::Click, move |app: &mut Tern, ev| {
					ev.stop();
					super::submit_op(app, id, DisasmOp::MakeFunction { ea }, PendingKind::Mutation);
					super::request_decompile(app, id, ea, il_create.clone());
					app.render();
				});
				ui.on(r.decomp_btn, EventKind::Click, move |app: &mut Tern, ev| {
					ev.stop();
					super::request_decompile(app, id, ea, il_decomp.clone());
					app.render();
				});
			} else {
				ui!(ui, body =>
					<div class="da-pseudo-empty">
						<span class="da-pseudo-empty-msg">{"Select a function to decompile."}</span>
					</div>
				);
			}
		},
	}
}

fn resolve_line_ea(func: &DecompiledFunc, line_no: u32, primary: Option<u64>) -> Option<u64> {
	primary.or_else(|| func.ea_map.iter().find(|s| s.line == line_no).map(|s| s.ea))
}

fn open_rename_for_selection(app: &mut Tern, id: u64) -> bool {
	let modal = {
		let Some(view) = app.stage.disasm(id) else {
			return false;
		};
		let Some(func) = &view.pseudo.func else {
			return false;
		};
		if let Some(hl) = view.pseudo.highlight.as_deref() {
			let var_name = hl
				.strip_prefix("lvar:")
				.or_else(|| hl.strip_prefix("var:"))
				.or_else(|| {
					func
						.lvars
						.iter()
						.find(|v| v.name == hl)
						.map(|v| v.name.as_str())
				});
			if let Some(name) = var_name {
				Some(ActiveModal::Rename {
					target:    name.to_owned(),
					lvar_func: Some(func.func_ea),
					old_name:  name.to_owned(),
					value:     name.to_owned(),
				})
			} else {
				Some(ActiveModal::Rename {
					target:    format!("0x{:x}", func.func_ea),
					lvar_func: None,
					old_name:  func.func_name.clone(),
					value:     func.func_name.clone(),
				})
			}
		} else {
			Some(ActiveModal::Rename {
				target:    format!("0x{:x}", func.func_ea),
				lvar_func: None,
				old_name:  func.func_name.clone(),
				value:     func.func_name.clone(),
			})
		}
	};
	let Some(modal) = modal else {
		return false;
	};
	super::open_modal(app, id, modal);
	true
}

fn open_retype_for_function(app: &mut Tern, id: u64) -> bool {
	let modal = {
		let Some(view) = app.stage.disasm(id) else {
			return false;
		};
		let Some(func) = &view.pseudo.func else {
			return false;
		};
		ActiveModal::SetType {
			target:        format!("0x{:x}", func.func_ea),
			is_local_type: false,
			value:         func.signature.clone(),
		}
	};
	super::open_modal(app, id, modal);
	true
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
			match chars.next() {
				Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
				None => String::new(),
			}
		},
	}
}

const fn token_class(kind: TokenKind) -> &'static str {
	match kind {
		TokenKind::Plain => "da-tk-plain",
		TokenKind::Mnemonic => "da-tk-mnem",
		TokenKind::BranchMnemonic => "da-tk-br",
		TokenKind::Register => "da-tk-reg",
		TokenKind::Immediate => "da-tk-imm",
		TokenKind::Address => "da-tk-addr",
		TokenKind::Symbol => "da-tk-sym",
		TokenKind::Import => "da-tk-imp",
		TokenKind::StringLit => "da-tk-str",
		TokenKind::Variable => "da-tk-var",
		TokenKind::Keyword => "da-tk-kw",
		TokenKind::TypeName => "da-tk-ty",
		TokenKind::Field => "da-tk-fld",
		TokenKind::Comment => "da-tk-cmt",
		TokenKind::Label => "da-tk-lbl",
		TokenKind::Directive => "da-tk-dir",
		TokenKind::Punctuation => "da-tk-punc",
	}
}
