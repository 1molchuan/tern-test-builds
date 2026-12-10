//! Synchronized Pseudocode / Decompiler view for `DisasmBlock`.
//!
//! Renders tokenized C / IL lines (`Pseudocode`, `Microcode`/`P-Code`, `HLIL`,
//! `MLIL`, `LLIL`, `Decompiler`) in `--mono` with bidirectional EA
//! synchronization (`Disasm <-> Pseudocode`), synchronized active & locked
//! token highlights across surfaces, precise local-variable targeting (`N`
//! rename, `Y` retype lvar/function, `=` map lvar, `/` pseudocode comment,
//! `\` toggle casts), and a full Hex-Rays header toolbar.

use stencil_disasm::{DecompiledFunc, DisasmOp, Token, TokenKind};
use stencil_kit::MenuItem;
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, Key, NodeId, PointerButton, ScrollBlock, Ui, ui};

use super::{ActiveModal, BackendPhase, DisasmView, PendingKind, PseudoState};
use crate::{
	session::disasm::{DisasmBlock, StageSurface},
	view::{Tern, menus as view_menus},
};

/// Per-widget UI state attached to `.da-pseudo` via `Ui::set_state`.
#[derive(Default)]
struct PseudoDom {
	/// Whether the decompiler diagnostic / notice banner is collapsed.
	notice_collapsed: bool,
}

/// Mounts the Pseudocode container inside `parent` and records DOM handles on
/// `state`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64, state: &mut PseudoState) {
	let r = ui!(ui, parent =>
		<section class="da-pseudo" tabindex="0" aria-label="Pseudocode">
			<header ref=head class="da-pseudo-head"/>
			<div ref=body class="da-pseudo-body"/>
		</section>
	);

	ui.set_state(r.root, PseudoDom::default());

	ui.on(r.root, EventKind::KeyDown, move |app: &mut Tern, ev| {
		if app
			.stage
			.disasm(id)
			.is_some_and(|v| !matches!(v.modal, ActiveModal::None))
		{
			return;
		}
		let Some(key_ev) = ev.as_key() else {
			return;
		};
		if key_ev.mods.primary || key_ev.mods.alt || key_ev.mods.secondary || key_ev.mods.shift {
			return;
		}
		let handled = match key_ev.key.lowercase() {
			Key::Char('n') => open_rename_for_selection(app, id),
			Key::Char('y') => open_retype_for_selection(app, id),
			Key::Char('=') => open_map_lvar_for_selection(app, id),
			Key::Char('/') => open_comment_for_active_line(app, id),
			Key::Char('\\') => {
				super::toggle_hide_casts(app, id);
				true
			},
			Key::Up => step_pseudo_line(app, id, -1),
			Key::Down => step_pseudo_line(app, id, 1),
			Key::Enter => jump_to_active_target(app, id),
			_ => false,
		};
		if handled {
			ev.stop();
			ev.prevent();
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
	let (Some(root), Some(head), Some(body)) =
		(view.pseudo.root, view.pseudo.head, view.pseudo.body)
	else {
		return;
	};
	let notice_collapsed = ui
		.state::<PseudoDom>(root)
		.is_some_and(|d| d.notice_collapsed);
	let sig = stencil_hash::hash((
		(
			view.pseudo.rev,
			view.pseudo.loading_ea,
			view.current_func_ea,
			view.pseudo.func.is_none().then_some(view.cursor_ea),
			&block.il_level,
			&view.meta.capabilities.il_levels,
			block.primary_surface,
			block.split_surface,
		),
		(
			block.split_open,
			view.decompile_opts.hide_casts,
			view.decompile_opts.collapse_decls,
			&view.linear.locked_highlights,
			&view.selected_lvar,
			notice_collapsed,
			matches!(view.phase, BackendPhase::Ready),
		),
	));
	if sig == view.pseudo.rendered_rev {
		return;
	}
	view.pseudo.rendered_rev = sig;

	let id = view.id;
	render_header(ui, head, view, block, id);
	render_body(ui, root, body, view, block, id, notice_collapsed);
}

fn render_header(ui: &mut Ui<Tern>, head: NodeId, view: &DisasmView, block: &DisasmBlock, id: u64) {
	ui.clear_children(head);

	let (title_text, title_tip) = if let Some(func) = &view.pseudo.func {
		let label = if !func.func_name.is_empty() {
			func.func_name.clone()
		} else if !func.signature.is_empty() {
			func.signature.clone()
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

	let in_split = block.split_open
		&& (block.primary_surface == StageSurface::Pseudo
			|| block.split_surface == StageSurface::Pseudo);
	let in_split_slot = block.split_open && block.split_surface == StageSurface::Pseudo;
	let hide_casts = view.decompile_opts.hide_casts;
	let collapse_decls = view.decompile_opts.collapse_decls;

	let title_wrap = ui!(ui, head =>
		<div class="da-pseudo-title-wrap">
			<button
				ref=title_btn
				class="da-pane-title da-pane-switcher da-pseudo-title"
				aria-haspopup="menu"
				title={title_tip}
			>
				<span class="da-pane-title-lbl">{title_text}</span>
				<span class="da-pane-chev" aria-hidden="true">{"▾"}</span>
			</button>
		</div>
	);

	let title_btn = title_wrap.title_btn;
	ui.on(title_btn, EventKind::PointerDown, move |app: &mut Tern, ev| {
		if ev.button != PointerButton::Primary {
			return;
		}
		ev.stop();
		ev.prevent();
		let rect = app.ui.rect(title_btn);
		open_surface_picker(app, id, in_split_slot, rect.x, rect.y + rect.h);
	});

	let controls = ui!(ui, head => <div class="da-pseudo-controls"/>).root;

	// Single microcode/IR icon toggle when the backend exposes lower IL levels
	// (2 levels: 1-click toggle Pseudocode <-> Microcode/P-Code; >2 levels like
	// Binary Ninja HLIL/MLIL/LLIL: opens a compact IL picker menu).
	let il_levels = &view.meta.capabilities.il_levels;
	if il_levels.len() > 1 {
		let active_il = view
			.pseudo
			.func
			.as_ref()
			.map(|f| f.il_level.as_str())
			.filter(|s| !s.is_empty())
			.or(block.il_level.as_deref())
			.or_else(|| il_levels.first().map(String::as_str))
			.unwrap_or("pseudocode");
		let default_il = il_levels
			.iter()
			.find(|l| l.eq_ignore_ascii_case("pseudocode"))
			.or_else(|| il_levels.first())
			.cloned()
			.unwrap_or_else(|| String::from("pseudocode"));
		let alt_il = il_levels
			.iter()
			.find(|l| !l.eq_ignore_ascii_case(&default_il))
			.cloned()
			.unwrap_or_else(|| String::from("microcode"));
		let is_micro = !active_il.eq_ignore_ascii_case(&default_il);
		let active_label = format_il_label(active_il);
		let alt_label = format_il_label(&alt_il);
		let tip = if il_levels.len() == 2 {
			if is_micro {
				format!("Showing {active_label} — click for Pseudocode")
			} else {
				format!("Toggle {alt_label}")
			}
		} else {
			format!("IR level: {active_label}")
		};
		let levels_cloned = il_levels.clone();
		let active_owned = active_il.to_owned();
		let il_btn = ui!(ui, controls =>
			<button
				class="btn sm quiet da-pane-act da-pane-toggle da-il-toggle"
				class:on={is_micro}
				aria-pressed={if is_micro { "true" } else { "false" }}
				title={tip}
				aria-label={format!("Toggle {alt_label}")}
			>
				<i:cpu/>
			</button>
		)
		.root;
		if levels_cloned.len() == 2 {
			let next_lvl = if is_micro { default_il } else { alt_il };
			ui.on(il_btn, EventKind::Click, move |app: &mut Tern, ev| {
				ev.stop();
				if let Some(pane) = app.session.pane_mut(id)
					&& let Some(b) = pane.disasm_mut()
				{
					b.il_level = Some(next_lvl.clone());
				}
				let fea = active_func_ea(app, id).unwrap_or(target_fea);
				if fea != 0 {
					super::request_decompile(app, id, fea, Some(next_lvl.clone()));
					app.render();
				}
			});
		} else {
			ui.on(il_btn, EventKind::PointerDown, move |app: &mut Tern, ev| {
				if ev.button != PointerButton::Primary {
					return;
				}
				ev.stop();
				ev.prevent();
				let rect = app.ui.rect(il_btn);
				let items: Vec<MenuItem<Tern>> = levels_cloned
					.iter()
					.map(|lvl| {
						let is_cur = lvl.eq_ignore_ascii_case(&active_owned);
						let lvl_c = lvl.clone();
						MenuItem::new(format_il_label(lvl))
							.checked(is_cur)
							.on_click(move |app: &mut Tern| {
								if let Some(pane) = app.session.pane_mut(id)
									&& let Some(b) = pane.disasm_mut()
								{
									b.il_level = Some(lvl_c.clone());
								}
								let fea = active_func_ea(app, id).unwrap_or(target_fea);
								if fea != 0 {
									super::request_decompile(app, id, fea, Some(lvl_c.clone()));
									app.render();
								}
							})
					})
					.collect();
				crate::view::menus::open_at(app, rect.x, rect.y + rect.h + 2.0, items);
			});
		}
	}

	let r = ui!(ui, controls =>
		<button
			ref=casts_btn
			class="btn sm quiet da-pane-act da-pane-toggle da-pseudo-casts"
			class:on={!hide_casts}
			class:is-dim={hide_casts}
			aria-pressed={if hide_casts { "false" } else { "true" }}
			title="Toggle explicit type casts (\\)"
		>{"Casts"}</button>
	);
	ui.on(r.casts_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::toggle_hide_casts(app, id);
	});

	let decls_btn = ui!(ui, controls =>
		<button
			class="btn sm quiet da-pane-act da-pane-toggle da-pseudo-decls"
			class:on={!collapse_decls}
			class:is-dim={collapse_decls}
			aria-pressed={if collapse_decls { "false" } else { "true" }}
			title="Toggle local variable declarations"
		>{"Decls"}</button>
	)
	.root;
	ui.on(decls_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::toggle_collapse_decls(app, id);
	});

	let refresh_btn = ui!(ui, controls =>
		<button
			class="btn sm quiet da-pane-act da-pseudo-refresh"
			title="Refresh decompilation bypassing cache"
			aria-label="Refresh decompilation"
		>
			<i:refresh/>
		</button>
	)
	.root;
	ui.on(refresh_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::request_decompile_current(app, id, true);
	});

	if in_split {
		let close_btn = ui!(ui, controls =>
			<button
				class="btn sm quiet da-pane-act da-pane-close"
				title="Close split view"
				aria-label="Close split view"
			>
				<i:x/>
			</button>
		)
		.root;
		ui.on(close_btn, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			super::close_split(app, id);
		});
	}
}

fn open_surface_picker(app: &mut Tern, id: u64, in_split_slot: bool, x: f32, y: f32) {
	let items: Vec<MenuItem<Tern>> = StageSurface::ALL
		.into_iter()
		.map(|surface| {
			let is_cur = surface == StageSurface::Pseudo;
			let mut item = MenuItem::new(surface.label()).checked(is_cur);
			item = item.on_click(move |app: &mut Tern| {
				if in_split_slot {
					super::set_split_surface(app, id, surface);
				} else {
					super::set_primary_surface(app, id, surface);
				}
			});
			item
		})
		.collect();
	view_menus::open_at(app, x, y, items);
}

fn render_body(
	ui: &mut Ui<Tern>,
	root: NodeId,
	body: NodeId,
	view: &DisasmView,
	block: &DisasmBlock,
	id: u64,
	notice_collapsed: bool,
) {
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
		let summary = if notice_collapsed {
			let first = notice.lines().next().unwrap_or(notice);
			let short = if first.chars().count() > 72 {
				let s: String = first.chars().take(71).collect();
				format!("{s}…")
			} else {
				first.to_owned()
			};
			format!("Diagnostic: {short}")
		} else {
			notice.to_owned()
		};
		let toggle_lbl = if notice_collapsed {
			"Show ▸"
		} else {
			"Hide ▾"
		};
		let n = ui!(ui, body =>
			<div class="da-pseudo-notice" class:is-collapsed={notice_collapsed} role="status">
				<span class="da-pseudo-notice-ico"><i:info/></span>
				<span class="da-pseudo-notice-txt">{summary}</span>
				<button ref=toggle_btn class="btn sm quiet da-pane-act" title="Toggle decompiler diagnostic">
					{toggle_lbl}
				</button>
			</div>
		);
		ui.on(n.toggle_btn, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			if let Some(dom) = app.ui.state_mut::<PseudoDom>(root) {
				dom.notice_collapsed = !dom.notice_collapsed;
			}
			if let Some(v) = app.stage.disasm_mut(id) {
				v.pseudo.rev = v.pseudo.rev.wrapping_add(1);
			}
			app.render();
		});
	}

	if func.lines.is_empty() {
		render_no_lines_cta(ui, body, view, block, id, func);
		return;
	}

	let code = ui!(ui, body => <div class="da-pseudo-code"/>).root;
	let mut first_synced: Option<NodeId> = None;
	let mut active_row_node: Option<NodeId> = None;

	for line in &func.lines {
		let line_no = line.line;
		let line_ea = resolve_line_ea(func, line_no, line.ea);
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
		if is_active {
			active_row_node = Some(row.root);
		}

		for tok in &line.tokens {
			let tok_lvar = resolve_token_lvar(func, tok);
			let is_active_hl = tok
				.ident
				.as_deref()
				.is_some_and(|i| view.pseudo.highlight.as_deref() == Some(i))
				|| tok_lvar
					.as_deref()
					.is_some_and(|lv| view.selected_lvar.as_deref() == Some(lv));
			let is_locked_hl = is_token_locked(view, tok, tok_lvar.as_deref());
			let is_hl = is_active_hl || is_locked_hl;
			let is_link = tok.target.is_some();
			let tk_cls = token_class(tok.kind);

			let span = ui!(ui, row.tokens =>
				<span
					class="da-tk"
					class={tk_cls}
					class:is-hl={is_hl}
					class:is-hl-lock={is_locked_hl}
					class:is-link={is_link}
				>
					{tok.text.clone()}
				</span>
			)
			.root;

			let ident = tok.ident.clone();
			let target = tok.target;
			let kind = tok.kind;
			let tok_text = tok.text.clone();
			let lvar_for_click = tok_lvar.clone();
			let lvar_for_ctx = tok_lvar;
			let clickable = !tok_text.trim().is_empty();

			if clickable {
				let ident_click = ident.clone();
				ui.on(span, EventKind::Click, move |app: &mut Tern, ev| {
					ev.stop();
					let next_hl = ident_click.as_ref().and_then(|ident_key| {
						app.stage
							.disasm(id)
							.and_then(|v| v.pseudo.highlight.as_deref())
							.is_none_or(|cur| cur != ident_key.as_str())
							.then(|| ident_key.clone())
					});
					let focus_node = if let Some(v) = app.stage.disasm_mut(id) {
						v.selected_lvar = lvar_for_click.clone();
						v.pseudo.active_line = Some(line_no);
						v.pseudo.rev = v.pseudo.rev.wrapping_add(1);
						Some(v.pseudo.root.unwrap_or(v.root))
					} else {
						None
					};
					if let Some(n) = focus_node {
						app.ui.focus(n);
					}
					if ident_click.is_some() {
						super::set_highlight(app, id, next_hl);
					}
					if let Some(ea) = line_ea {
						super::sync_ea(app, id, ea);
					} else {
						app.render();
					}
				});

				ui.on(span, EventKind::PointerDown, move |app: &mut Tern, ev| {
					if ev.button != PointerButton::Secondary {
						return;
					}
					ev.stop();
					ev.prevent();
					let focus_node = if let Some(v) = app.stage.disasm_mut(id) {
						v.selected_lvar = lvar_for_ctx.clone();
						v.pseudo.active_line = Some(line_no);
						v.pseudo.rev = v.pseudo.rev.wrapping_add(1);
						Some(v.pseudo.root.unwrap_or(v.root))
					} else {
						None
					};
					if let Some(n) = focus_node {
						app.ui.focus(n);
					}
					if let Some(ea) = line_ea {
						super::sync_ea(app, id, ea);
					}
					super::menus::pseudo_line(
						app,
						id,
						ev.x,
						ev.y,
						line_ea,
						Some(tok_text.as_str()),
						Some(kind),
						target,
					);
				});
			}

			if let Some(target_ea) = target {
				ui.on(span, EventKind::DblClick, move |app: &mut Tern, ev| {
					ev.stop();
					super::jump_to(app, id, target_ea);
				});
			}
		}

		ui.on(row.root, EventKind::Click, move |app: &mut Tern, _| {
			let focus_node = if let Some(v) = app.stage.disasm_mut(id) {
				v.selected_lvar = None;
				v.pseudo.active_line = Some(line_no);
				v.pseudo.rev = v.pseudo.rev.wrapping_add(1);
				Some(v.pseudo.root.unwrap_or(v.root))
			} else {
				None
			};
			if let Some(n) = focus_node {
				app.ui.focus(n);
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
			let focus_node = if let Some(v) = app.stage.disasm_mut(id) {
				v.selected_lvar = None;
				v.pseudo.active_line = Some(line_no);
				v.pseudo.rev = v.pseudo.rev.wrapping_add(1);
				Some(v.pseudo.root.unwrap_or(v.root))
			} else {
				None
			};
			if let Some(n) = focus_node {
				app.ui.focus(n);
			}
			if let Some(ea) = line_ea {
				super::sync_ea(app, id, ea);
			}
			super::menus::pseudo_line(app, id, ev.x, ev.y, line_ea, None, None, None);
		});
	}

	if let Some(scroll_node) = active_row_node.or(first_synced) {
		ui.scroll_into_view_within(scroll_node, body, ScrollBlock::Nearest);
	}
}

fn render_no_lines_cta(
	ui: &mut Ui<Tern>,
	body: NodeId,
	view: &DisasmView,
	block: &DisasmBlock,
	id: u64,
	func: &DecompiledFunc,
) {
	let ea = if func.func_ea != 0 {
		func.func_ea
	} else {
		view.current_func_ea.unwrap_or(view.cursor_ea)
	};
	let ea_label = if ea != 0 {
		view.fmt_ea(ea)
	} else {
		String::from("cursor")
	};
	let il_create = block.il_level.clone();
	let show_create = ea != 0 && view.current_func_ea.is_none();
	let r = ui!(ui, body =>
		<div class="da-pseudo-empty">
			<span class="da-pseudo-empty-msg">
				{"No pseudocode lines returned for this function."}
			</span>
			<div class="da-pseudo-empty-acts">
				<button
					ref=create_btn
					class="btn sm tint"
					class:hidden={!show_create}
					title="Create a function at the current address and decompile it (P)"
				>{format!("Create function at {ea_label} (P)")}</button>
				<button
					ref=decomp_btn
					class="btn sm quiet"
					title="Decompile function (F5)"
				>{"Decompile (F5)"}</button>
			</div>
		</div>
	);
	ui.set_attr(r.decomp_btn, "disabled", ea == 0);
	if show_create {
		ui.on(r.create_btn, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			super::submit_op(app, id, DisasmOp::MakeFunction { ea }, PendingKind::Mutation);
			super::request_decompile(app, id, ea, il_create.clone());
			app.render();
		});
	}
	ui.on(r.decomp_btn, EventKind::Click, move |app: &mut Tern, ev| {
		ev.stop();
		super::request_decompile_current(app, id, true);
	});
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
						<div class="da-pseudo-empty-acts">
							<button ref=btn class="btn sm tint" title="Decompile function (F5)">
								{"Decompile (F5)"}
							</button>
						</div>
					</div>
				);
				ui.on(r.btn, EventKind::Click, move |app: &mut Tern, ev| {
					ev.stop();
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
								title="Attempt decompilation at the current address (F5)"
							>{"Decompile (F5)"}</button>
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

fn active_func_ea(app: &Tern, id: u64) -> Option<u64> {
	app.stage.disasm(id).and_then(|v| {
		v.pseudo
			.func
			.as_ref()
			.map(|f| f.func_ea)
			.filter(|&ea| ea != 0)
			.or(v.current_func_ea)
			.or_else(|| (v.cursor_ea != 0).then_some(v.cursor_ea))
	})
}

fn resolve_line_ea(func: &DecompiledFunc, line_no: u32, primary: Option<u64>) -> Option<u64> {
	primary.or_else(|| func.ea_map.iter().find(|s| s.line == line_no).map(|s| s.ea))
}

fn resolve_token_lvar(func: &DecompiledFunc, tok: &Token) -> Option<String> {
	if let Some(lv) = tok.lvar_name.as_deref().filter(|s| !s.is_empty()) {
		return Some(lv.to_owned());
	}
	if let Some(ident) = tok.ident.as_deref()
		&& let Some(stripped) = ident
			.strip_prefix("lvar:")
			.or_else(|| ident.strip_prefix("var:"))
		&& !stripped.is_empty()
	{
		return Some(stripped.to_owned());
	}
	let trimmed = tok.text.trim();
	if !trimmed.is_empty() && func.lvars.iter().any(|v| v.name == trimmed) {
		return Some(trimmed.to_owned());
	}
	None
}

fn is_token_locked(view: &DisasmView, tok: &Token, tok_lvar: Option<&str>) -> bool {
	if let Some(ident) = tok.ident.as_deref()
		&& view.linear.locked_highlights.iter().any(|l| l == ident)
	{
		return true;
	}
	if let Some(lv) = tok_lvar
		&& view.linear.locked_highlights.iter().any(|l| {
			l == lv || l.strip_prefix("lvar:") == Some(lv) || l.strip_prefix("var:") == Some(lv)
		}) {
		return true;
	}
	false
}

fn resolve_selected_lvar(view: &DisasmView, func: &DecompiledFunc) -> Option<String> {
	if let Some(lv) = view.selected_lvar.as_deref().filter(|s| !s.is_empty()) {
		return Some(lv.to_owned());
	}
	let hl = view.pseudo.highlight.as_deref()?;
	hl.strip_prefix("lvar:")
		.or_else(|| hl.strip_prefix("var:"))
		.or_else(|| {
			func
				.lvars
				.iter()
				.find(|v| v.name == hl)
				.map(|v| v.name.as_str())
		})
		.map(str::to_owned)
}

fn open_rename_for_selection(app: &mut Tern, id: u64) -> bool {
	let modal = {
		let Some(view) = app.stage.disasm(id) else {
			return false;
		};
		let Some(func) = &view.pseudo.func else {
			return false;
		};
		if let Some(name) = resolve_selected_lvar(view, func) {
			ActiveModal::Rename {
				target:    name.clone(),
				lvar_func: Some(func.func_ea),
				old_name:  name.clone(),
				value:     name,
			}
		} else {
			ActiveModal::Rename {
				target:    format!("0x{:x}", func.func_ea),
				lvar_func: None,
				old_name:  func.func_name.clone(),
				value:     func.func_name.clone(),
			}
		}
	};
	super::open_modal(app, id, modal);
	true
}

fn open_retype_for_selection(app: &mut Tern, id: u64) -> bool {
	let modal = {
		let Some(view) = app.stage.disasm(id) else {
			return false;
		};
		let Some(func) = &view.pseudo.func else {
			return false;
		};
		if let Some(name) = resolve_selected_lvar(view, func) {
			let decl = func
				.lvars
				.iter()
				.find(|lv| lv.name == name)
				.map(|lv| lv.ty.clone())
				.unwrap_or_default();
			ActiveModal::SetLvarType { func_ea: func.func_ea, name, decl }
		} else {
			ActiveModal::SetType {
				target:        format!("0x{:x}", func.func_ea),
				is_local_type: false,
				value:         func.signature.clone(),
			}
		}
	};
	super::open_modal(app, id, modal);
	true
}

fn open_map_lvar_for_selection(app: &mut Tern, id: u64) -> bool {
	let Some((func_ea, src_name)) = app.stage.disasm(id).and_then(|view| {
		let func = view.pseudo.func.as_ref()?;
		let name = resolve_selected_lvar(view, func)?;
		Some((func.func_ea, name))
	}) else {
		return false;
	};
	super::open_modal(app, id, ActiveModal::MapLvar { func_ea, src_name, selected: 0 });
	true
}

fn open_comment_for_active_line(app: &mut Tern, id: u64) -> bool {
	let Some(ea) = app.stage.disasm(id).and_then(|view| {
		let func = view.pseudo.func.as_ref()?;
		let line_ea = view.pseudo.active_line.and_then(|ln| {
			let line = func.lines.iter().find(|l| l.line == ln);
			resolve_line_ea(func, ln, line.and_then(|l| l.ea))
		});
		line_ea
			.or_else(|| (view.cursor_ea != 0).then_some(view.cursor_ea))
			.or_else(|| (func.func_ea != 0).then_some(func.func_ea))
	}) else {
		return false;
	};
	super::open_comment_modal(app, id, ea, "pseudo");
	true
}

fn step_pseudo_line(app: &mut Tern, id: u64, delta: i32) -> bool {
	let next_ea = {
		let Some(view) = app.stage.disasm_mut(id) else {
			return false;
		};
		let Some(func) = &view.pseudo.func else {
			return false;
		};
		if func.lines.is_empty() {
			return false;
		}
		let cur_idx = view
			.pseudo
			.active_line
			.and_then(|ln| func.lines.iter().position(|l| l.line == ln))
			.or_else(|| {
				func
					.lines
					.iter()
					.position(|l| view.pseudo.synced_lines.contains(&l.line))
			})
			.unwrap_or(0);
		let next_idx = if delta < 0 {
			cur_idx.saturating_sub(delta.unsigned_abs() as usize)
		} else {
			cur_idx
				.saturating_add(delta as usize)
				.min(func.lines.len() - 1)
		};
		let line = &func.lines[next_idx];
		let line_no = line.line;
		let line_ea = resolve_line_ea(func, line_no, line.ea);
		view.pseudo.active_line = Some(line_no);
		view.pseudo.rev = view.pseudo.rev.wrapping_add(1);
		line_ea
	};
	if let Some(ea) = next_ea {
		super::sync_ea(app, id, ea);
	} else {
		app.render();
	}
	true
}

fn jump_to_active_target(app: &mut Tern, id: u64) -> bool {
	let target_ea = app.stage.disasm(id).and_then(|view| {
		let func = view.pseudo.func.as_ref()?;
		let line = view
			.pseudo
			.active_line
			.and_then(|ln| func.lines.iter().find(|l| l.line == ln))
			.or_else(|| {
				func
					.lines
					.iter()
					.find(|l| view.pseudo.synced_lines.contains(&l.line))
			})?;
		if let Some(hl) = view.pseudo.highlight.as_deref()
			&& let Some(t) = line
				.tokens
				.iter()
				.find(|tok| tok.ident.as_deref() == Some(hl) && tok.target.is_some())
				.and_then(|tok| tok.target)
		{
			return Some(t);
		}
		line.tokens.iter().find_map(|tok| tok.target)
	});
	let Some(dst) = target_ea else {
		return false;
	};
	super::jump_to(app, id, dst);
	true
}

fn format_il_label(raw: &str) -> String {
	match raw.to_ascii_lowercase().as_str() {
		"pseudocode" => String::from("Pseudocode"),
		"microcode" => String::from("Microcode"),
		"pcode" | "p-code" => String::from("P-Code"),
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
