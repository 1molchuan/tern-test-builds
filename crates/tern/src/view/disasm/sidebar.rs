//! Left docked Navigator sidebar for `DisasmBlock`.
//!
//! Houses all 7 binary tables (`Funcs · Strings · Types · Imports · Exports ·
//! Segs · Marks`) with a collapsible 44px icon rail (`.da-side-rail`), live
//! server-side or static filtering, multi-key sorting, an inline Type Layout
//! Inspector + C Declaration editor, and persistent address bookmarks.

use stencil_disasm::{
	DisasmOp, ExportInfo, FunctionInfo, ImportInfo, ListSort, SegmentInfo, StringInfo, TypeDetail,
	TypeKind, TypeSummary,
};
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, Key, NodeId, PointerButton, Ui, ui};

use super::{ActiveModal, BackendPhase, DisasmView, PendingKind, SidebarState};
use crate::{
	session::{
		Pane,
		disasm::{DisasmBlock, SideTab},
	},
	view::Tern,
};

/// Maximum rows rendered per sidebar page to keep layout & paint instant.
const MAX_VISIBLE_ROWS: usize = 500;

/// Mounts the docked navigator sidebar inside `parent` and stores handles in
/// `state`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64, state: &mut SidebarState) {
	let r = ui!(ui, parent =>
		<aside class="da-side" aria-label="Navigator">
			<div ref=rail class="da-side-rail" role="tablist" aria-label="Navigator tabs"/>
			<div ref=expanded class="da-side-expanded">
				<div ref=tabs_row class="da-side-tabs" role="tablist"/>
				<div class="da-side-toolbar">
					<div class="da-side-search">
						<span class="da-side-search-ico"><i:search/></span>
						<input ref=filter_input class="da-side-filter" autocomplete="off" spellcheck="false"
							placeholder="Filter…"/>
					</div>
					<button ref=sort_btn class="btn sm quiet da-side-sort" title="Cycle sort order">{"Addr"}</button>
					<button ref=collapse_btn class="btn sm quiet da-side-collapse" title="Collapse sidebar ([)"
						aria-label="Collapse sidebar">
						<i:sidebar/>
					</button>
				</div>
				<div ref=list_host class="da-side-list"/>
				<div ref=type_detail_host class="da-type-detail"/>
			</div>
		</aside>
	);

	// 44px collapsed icon rail: 1 button per SideTab in canonical SideTab::ALL
	// order.
	for tab in SideTab::ALL {
		let btn = mount_rail_button(ui, r.rail, tab);
		ui.on(btn, EventKind::Click, move |app: &mut Tern, _| {
			super::set_side_tab(app, id, tab);
		});
	}

	// Filter input: live server-side query when ready, or client-side in static
	// mode.
	let filter_node = r.filter_input;
	ui.on(filter_node, EventKind::Input, move |app: &mut Tern, ev| {
		let q = app.ui.input_value(ev.target).to_owned();
		on_filter_changed(app, id, q);
	});
	ui.on(filter_node, EventKind::KeyDown, move |app: &mut Tern, ev| {
		let Some(key_ev) = ev.as_key() else {
			return;
		};
		match key_ev.key {
			Key::Escape => {
				ev.stop();
				ev.prevent();
				let cur = app.ui.input_value(filter_node).to_owned();
				if !cur.is_empty() {
					app.ui.set_input_value(filter_node, "");
					on_filter_changed(app, id, String::new());
				} else if let Some(view) = app.stage.disasm(id) {
					app.ui.focus(view.root);
				}
			},
			Key::Enter => {
				ev.stop();
				ev.prevent();
				jump_first_match(app, id);
			},
			_ => {
				// Prevent bare single-key disasm shortcuts from firing while
				// typing.
				if !key_ev.mods.primary && !key_ev.mods.alt && !key_ev.mods.secondary {
					ev.stop();
				}
			},
		}
	});

	// Sort toggle button.
	ui.on(r.sort_btn, EventKind::Click, move |app: &mut Tern, _| {
		cycle_sort(app, id);
	});

	// Collapse sidebar button.
	ui.on(r.collapse_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::toggle_sidebar(app, id);
	});

	state.root = Some(r.root);
	state.tabs_row = Some(r.tabs_row);
	state.filter_input = Some(r.filter_input);
	state.list_host = Some(r.list_host);
	state.type_detail_host = Some(r.type_detail_host);
	state.rev = 1;
}

/// Focuses the sidebar filter input if mounted.
pub fn focus_filter(ui: &mut Ui<Tern>, view: &DisasmView) -> bool {
	let Some(input) = view.sidebar.filter_input else {
		return false;
	};
	ui.focus(input);
	true
}

/// Synchronizes the sidebar DOM against `view.sidebar` and `block`.
pub fn sync(ui: &mut Ui<Tern>, view: &mut DisasmView, block: &DisasmBlock) {
	let (Some(root), Some(tabs_row), Some(list_host), Some(type_detail_host)) = (
		view.sidebar.root,
		view.sidebar.tabs_row,
		view.sidebar.list_host,
		view.sidebar.type_detail_host,
	) else {
		return;
	};

	let sig = stencil_hash::hash((
		(
			view.sidebar.rev,
			block.side_tab as u8,
			block.side_collapsed,
			block.demangle,
			view.current_func_ea,
			view.cursor_ea,
			block.bookmarks.len(),
		),
		(
			view.meta.counts.functions,
			view.meta.counts.strings,
			view.meta.counts.types,
			view.meta.counts.imports,
			view.meta.counts.exports,
			view.sidebar.sort as u8,
		),
	));
	if sig == view.sidebar.rendered_rev {
		return;
	}
	view.sidebar.rendered_rev = sig;

	let id = view.id;

	// Toggle collapsed rail vs expanded content.
	let children = ui.children(root).to_vec();
	if children.len() >= 2 {
		let rail = children[0];
		let expanded = children[1];
		ui.set_attr(rail, "hidden", !block.side_collapsed);
		ui.toggle_class(rail, "hidden", !block.side_collapsed);
		ui.set_attr(expanded, "hidden", block.side_collapsed);
		ui.toggle_class(expanded, "hidden", block.side_collapsed);

		// Update active highlight and tooltip counts on rail buttons.
		let rail_btns = ui.children(rail).to_vec();
		for (tab, btn) in SideTab::ALL.into_iter().zip(rail_btns) {
			let count = tab_count(view, block, tab);
			ui.toggle_class(btn, "on", tab == block.side_tab);
			ui.set_attr(btn, "title", format!("{} ({count})", tab.label()));
		}

		// Update sort button label (toolbar is child 1 of expanded, sort_btn is
		// child 1 of toolbar).
		let exp_children = ui.children(expanded).to_vec();
		if exp_children.len() >= 2 {
			let toolbar_children = ui.children(exp_children[1]).to_vec();
			if toolbar_children.len() >= 2 {
				ui.set_text(toolbar_children[1], sort_label(view.sidebar.sort));
			}
		}
	}

	if block.side_collapsed {
		return;
	}

	// Render compact 7-tab strip with tabular counts.
	render_tabs(ui, tabs_row, view, block, id);

	// Render active tab's list rows.
	ui.clear_children(list_host);
	match block.side_tab {
		SideTab::Functions => render_functions(ui, list_host, view, block, id),
		SideTab::Strings => render_strings(ui, list_host, view, id),
		SideTab::Types => render_types(ui, list_host, view, id),
		SideTab::Imports => render_imports(ui, list_host, view, id),
		SideTab::Exports => render_exports(ui, list_host, view, id),
		SideTab::Segments => render_segments(ui, list_host, view, id),
		SideTab::Bookmarks => render_bookmarks(ui, list_host, view, block, id),
	}

	// Render inline Type Layout Inspector panel at the bottom when on Types tab.
	ui.clear_children(type_detail_host);
	let show_detail = block.side_tab == SideTab::Types && view.sidebar.selected_type.is_some();
	ui.set_attr(type_detail_host, "hidden", !show_detail);
	ui.toggle_class(type_detail_host, "hidden", !show_detail);
	if show_detail && let Some(detail) = &view.sidebar.selected_type {
		render_type_detail(ui, type_detail_host, detail, id);
	}
}

fn mount_rail_button(ui: &mut Ui<Tern>, rail: NodeId, tab: SideTab) -> NodeId {
	let tip = tab.label();
	match tab {
		SideTab::Functions => {
			ui!(ui, rail =>
				<button class="da-rail-btn" title={tip} aria-label={tip}><i:code/></button>
			)
			.root
		},
		SideTab::Strings => {
			ui!(ui, rail =>
				<button class="da-rail-btn" title={tip} aria-label={tip}><i:text-quote/></button>
			)
			.root
		},
		SideTab::Types => {
			ui!(ui, rail =>
				<button class="da-rail-btn" title={tip} aria-label={tip}><i:box/></button>
			)
			.root
		},
		SideTab::Imports => {
			ui!(ui, rail =>
				<button class="da-rail-btn" title={tip} aria-label={tip}><i:log-in/></button>
			)
			.root
		},
		SideTab::Exports => {
			ui!(ui, rail =>
				<button class="da-rail-btn" title={tip} aria-label={tip}><i:log-out/></button>
			)
			.root
		},
		SideTab::Segments => {
			ui!(ui, rail =>
				<button class="da-rail-btn" title={tip} aria-label={tip}><i:layers/></button>
			)
			.root
		},
		SideTab::Bookmarks => {
			ui!(ui, rail =>
				<button class="da-rail-btn" title={tip} aria-label={tip}><i:star/></button>
			)
			.root
		},
	}
}

fn render_tabs(
	ui: &mut Ui<Tern>,
	tabs_row: NodeId,
	view: &DisasmView,
	block: &DisasmBlock,
	id: u64,
) {
	ui.clear_children(tabs_row);
	for tab in SideTab::ALL {
		let is_on = tab == block.side_tab;
		let count = tab_count(view, block, tab);
		let btn = ui!(ui, tabs_row =>
			<button class="da-side-tab" class:on={is_on} role="tab" title={format!("{} ({count})", tab.label())}>
				<span class="da-side-tab-lbl">{tab.label()}</span>
				<span class="da-side-tab-cnt">{format_compact_count(count)}</span>
			</button>
		)
		.root;
		ui.on(btn, EventKind::Click, move |app: &mut Tern, _| {
			super::set_side_tab(app, id, tab);
			let q = app
				.stage
				.disasm(id)
				.map(|v| v.sidebar.filter.clone())
				.unwrap_or_default();
			if !q.is_empty() {
				dispatch_tab_query(app, id, tab);
			}
		});
	}
}

fn render_functions(
	ui: &mut Ui<Tern>,
	host: NodeId,
	view: &DisasmView,
	block: &DisasmBlock,
	id: u64,
) {
	let q = view.sidebar.filter.trim().to_ascii_lowercase();
	let client_filter = !q.is_empty() && view.phase != BackendPhase::Ready;

	let mut rows: Vec<&FunctionInfo> = view
		.sidebar
		.functions
		.iter()
		.filter(|f| {
			if !client_filter {
				return true;
			}
			f.name.to_ascii_lowercase().contains(&q)
				|| f
					.demangled
					.as_deref()
					.is_some_and(|d| d.to_ascii_lowercase().contains(&q))
				|| format!("0x{:x}", f.ea).contains(&q)
		})
		.collect();

	if view.phase != BackendPhase::Ready {
		sort_functions(&mut rows, view.sidebar.sort);
	}

	let total = if client_filter {
		rows.len() as u64
	} else {
		view.sidebar.functions_total.max(rows.len() as u64)
	};
	let shown = rows.len().min(MAX_VISIBLE_ROWS);

	if shown == 0 {
		render_empty_list(ui, host, "No matching functions.");
		return;
	}

	for f in rows.into_iter().take(MAX_VISIBLE_ROWS) {
		let display = if block.demangle {
			f.demangled.as_deref().unwrap_or(&f.name)
		} else {
			f.name.as_str()
		};
		let is_cur = view.current_func_ea == Some(f.ea);
		let ea_str = view.fmt_ea(f.ea);
		let size_str = format_bytes(f.size);
		let r = ui!(ui, host =>
			<div class="da-row" class:on={is_cur} title={display.to_owned()}>
				<span class="da-row-main">
					<span class="da-row-lbl">{display.to_owned()}</span>
					<span ref=chips class="da-row-chips"/>
				</span>
				<span class="da-row-meta">
					<span class="da-row-ea">{ea_str}</span>
					<span class="da-row-sz">{size_str}</span>
				</span>
			</div>
		);
		for flag in &f.flags {
			if matches!(flag.as_str(), "lib" | "thunk" | "noreturn") {
				ui!(ui, r.chips => <span class="da-chip">{flag.clone()}</span>);
			}
		}
		let ea = f.ea;
		let menu_name = f.name.clone();
		ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, ea);
		});
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.stop();
			ev.prevent();
			super::menus::function_row(app, id, ev.x, ev.y, ea, menu_name.clone());
		});
	}

	render_list_footer(ui, host, shown, total);
}

fn render_strings(ui: &mut Ui<Tern>, host: NodeId, view: &DisasmView, id: u64) {
	let q = view.sidebar.filter.trim().to_ascii_lowercase();
	let client_filter = !q.is_empty() && view.phase != BackendPhase::Ready;

	let mut rows: Vec<&StringInfo> = view
		.sidebar
		.strings
		.iter()
		.filter(|s| {
			if !client_filter {
				return true;
			}
			s.text.to_ascii_lowercase().contains(&q) || format!("0x{:x}", s.ea).contains(&q)
		})
		.collect();

	if view.phase != BackendPhase::Ready {
		sort_strings(&mut rows, view.sidebar.sort);
	}

	let total = if client_filter {
		rows.len() as u64
	} else {
		view.sidebar.strings_total.max(rows.len() as u64)
	};
	let shown = rows.len().min(MAX_VISIBLE_ROWS);

	if shown == 0 {
		render_empty_list(ui, host, "No matching strings.");
		return;
	}

	for s in rows.into_iter().take(MAX_VISIBLE_ROWS) {
		let preview = escape_string_preview(&s.text, 96);
		let ea_str = view.fmt_ea(s.ea);
		let enc = if s.encoding.is_empty() {
			"ascii"
		} else {
			s.encoding.as_str()
		};
		let r = ui!(ui, host =>
			<div class="da-row" title={s.text.clone()}>
				<span class="da-row-main">
					<span class="da-row-lbl da-mono">{preview}</span>
				</span>
				<span class="da-row-meta">
					<span class="da-chip">{enc.to_owned()}</span>
					<span ref=xref_slot/>
					<span class="da-row-ea">{ea_str}</span>
				</span>
			</div>
		);
		if s.xrefs > 0 {
			ui!(ui, r.xref_slot =>
				<span class="da-chip" title={format!("{} cross-references", s.xrefs)}>
					{format!("{}x", s.xrefs)}
				</span>
			);
		}
		let ea = s.ea;
		let menu_text = s.text.clone();
		ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, ea);
		});
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.stop();
			ev.prevent();
			super::menus::string_row(app, id, ev.x, ev.y, ea, menu_text.clone());
		});
	}

	render_list_footer(ui, host, shown, total);
}

fn render_types(ui: &mut Ui<Tern>, host: NodeId, view: &DisasmView, id: u64) {
	// Top action row with "+ New Type" button.
	let bar = ui!(ui, host =>
		<div class="da-types-bar">
			<span class="da-types-bar-lbl">{"Local types"}</span>
			<button ref=add_btn class="btn sm tint">
				<i:plus/><span>{"New Type"}</span>
			</button>
		</div>
	);
	ui.on(bar.add_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::open_modal(app, id, ActiveModal::SetType {
			target:        String::new(),
			is_local_type: true,
			value:         String::from("struct NewStruct {\n\tuint64_t field0;\n};"),
		});
	});

	let q = view.sidebar.filter.trim().to_ascii_lowercase();
	let client_filter = !q.is_empty() && view.phase != BackendPhase::Ready;

	let mut rows: Vec<&TypeSummary> = view
		.sidebar
		.types
		.iter()
		.filter(|t| !client_filter || t.name.to_ascii_lowercase().contains(&q))
		.collect();

	match view.sidebar.sort {
		ListSort::Name => rows.sort_by(|a, b| a.name.cmp(&b.name)),
		ListSort::SizeDesc => rows.sort_by(|a, b| b.size.cmp(&a.size).then(a.name.cmp(&b.name))),
		ListSort::Address | ListSort::XrefsDesc => {},
	}

	let total = if client_filter {
		rows.len() as u64
	} else {
		view.sidebar.types_total.max(rows.len() as u64)
	};
	let shown = rows.len().min(MAX_VISIBLE_ROWS);

	if shown == 0 {
		render_empty_list(ui, host, "No local types loaded.");
		return;
	}

	let active_name = view.sidebar.selected_type.as_ref().map(|d| d.name.as_str());

	for t in rows.into_iter().take(MAX_VISIBLE_ROWS) {
		let is_on = active_name == Some(t.name.as_str());
		let kind_lbl = type_kind_label(t.kind);
		let meta_txt = if t.member_count > 0 {
			format!("{} · {}f", format_bytes(t.size), t.member_count)
		} else {
			format_bytes(t.size)
		};
		let row = ui!(ui, host =>
			<div class="da-row" class:on={is_on} title={t.name.clone()}>
				<span class="da-row-main">
					<span class="da-chip da-type-kind">{kind_lbl}</span>
					<span class="da-row-lbl">{t.name.clone()}</span>
				</span>
				<span class="da-row-meta">
					<span class="da-row-sz">{meta_txt}</span>
				</span>
			</div>
		)
		.root;
		let name = t.name.clone();
		let menu_name = t.name.clone();
		let menu_c_decl = view
			.sidebar
			.selected_type
			.as_ref()
			.filter(|d| d.name == t.name)
			.map(|d| d.c_decl.clone());
		ui.on(row, EventKind::Click, move |app: &mut Tern, _| {
			super::request_type_detail(app, id, name.clone());
		});
		ui.on(row, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.stop();
			ev.prevent();
			let c_decl = app
				.stage
				.disasm(id)
				.and_then(|v| v.sidebar.selected_type.as_ref())
				.filter(|d| d.name == menu_name)
				.map(|d| d.c_decl.clone())
				.or_else(|| menu_c_decl.clone());
			super::menus::type_row(app, id, ev.x, ev.y, menu_name.clone(), c_decl);
		});
	}

	render_list_footer(ui, host, shown, total);
}

fn render_type_detail(ui: &mut Ui<Tern>, host: NodeId, detail: &TypeDetail, id: u64) {
	let kind_lbl = type_kind_label(detail.kind);
	let size_meta = format!("{} (align {})", format_bytes(detail.size), detail.align.max(1));
	let head_r = ui!(ui, host =>
		<div class="da-td-head">
			<div class="da-td-title-wrap">
				<span class="da-chip da-type-kind">{kind_lbl}</span>
				<span class="da-td-title" title={detail.name.clone()}>{detail.name.clone()}</span>
				<span class="da-td-size">{size_meta}</span>
			</div>
			<div class="da-td-acts">
				<button ref=edit_btn class="btn sm quiet" title="Edit C declaration">{"Edit C Decl"}</button>
				<button ref=close_btn class="btn sm quiet" title="Close type layout" aria-label="Close type layout">
					<i:x/>
				</button>
			</div>
		</div>
	);
	let members_box = ui!(ui, host => <div class="da-td-members"/>).root;
	let cdecl_box = ui!(ui, host => <div class="da-td-cdecl-wrap"/>).root;

	let tname = detail.name.clone();
	let c_decl = detail.c_decl.clone();
	ui.on(head_r.edit_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::open_modal(app, id, ActiveModal::SetType {
			target:        tname.clone(),
			is_local_type: true,
			value:         c_decl.clone(),
		});
	});
	ui.on(head_r.close_btn, EventKind::Click, move |app: &mut Tern, _| {
		if let Some(view) = app.stage.disasm_mut(id) {
			view.sidebar.selected_type = None;
			view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
		}
		app.render();
	});

	if !detail.members.is_empty() {
		let is_enum = detail.kind == TypeKind::Enum;
		for m in &detail.members {
			let off_str = if is_enum {
				format!("= 0x{:x}", m.offset)
			} else {
				format!("+0x{:02x}", m.offset)
			};
			let sz_str = if m.size > 0 {
				format_bytes(m.size)
			} else {
				String::new()
			};
			let tip = m
				.comment
				.clone()
				.unwrap_or_else(|| format!("{} {}", m.ty, m.name));
			ui!(ui, members_box =>
				<div class="da-td-member" title={tip}>
					<span class="da-td-off da-mono">{off_str}</span>
					<span class="da-td-ty da-mono">{m.ty.clone()}</span>
					<span class="da-td-name">{m.name.clone()}</span>
					<span class="da-td-msz">{sz_str}</span>
				</div>
			);
		}
	}

	if !detail.c_decl.is_empty() {
		ui!(ui, cdecl_box =>
			<pre class="da-type-cdecl da-mono">{detail.c_decl.clone()}</pre>
		);
	}
}

fn render_imports(ui: &mut Ui<Tern>, host: NodeId, view: &DisasmView, id: u64) {
	let q = view.sidebar.filter.trim().to_ascii_lowercase();
	let client_filter = !q.is_empty() && view.phase != BackendPhase::Ready;

	let mut rows: Vec<&ImportInfo> = view
		.sidebar
		.imports
		.iter()
		.filter(|imp| {
			if !client_filter {
				return true;
			}
			imp.name.to_ascii_lowercase().contains(&q)
				|| imp.module.to_ascii_lowercase().contains(&q)
				|| format!("0x{:x}", imp.ea).contains(&q)
		})
		.collect();

	match view.sidebar.sort {
		ListSort::Address => rows.sort_by_key(|i| i.ea),
		ListSort::Name => rows.sort_by(|a, b| a.module.cmp(&b.module).then(a.name.cmp(&b.name))),
		ListSort::XrefsDesc | ListSort::SizeDesc => {
			rows.sort_by(|a, b| b.xrefs.cmp(&a.xrefs).then(a.ea.cmp(&b.ea)));
		},
	}

	let total = if client_filter {
		rows.len() as u64
	} else {
		view.sidebar.imports_total.max(rows.len() as u64)
	};
	let shown = rows.len().min(MAX_VISIBLE_ROWS);

	if shown == 0 {
		render_empty_list(ui, host, "No matching imports.");
		return;
	}

	for imp in rows.into_iter().take(MAX_VISIBLE_ROWS) {
		let full = if imp.module.is_empty() {
			imp.name.clone()
		} else {
			format!("{}!{}", imp.module, imp.name)
		};
		let ea_str = view.fmt_ea(imp.ea);
		let r = ui!(ui, host =>
			<div class="da-row" title={full.clone()}>
				<span class="da-row-main">
					<span ref=lbl class="da-row-lbl"/>
				</span>
				<span class="da-row-meta">
					<span ref=xref_slot/>
					<span class="da-row-ea">{ea_str}</span>
				</span>
			</div>
		);
		if imp.module.is_empty() {
			ui.set_text(r.lbl, &imp.name);
		} else {
			ui!(ui, r.lbl => <span class="dim">{format!("{}!", imp.module)}</span>);
			ui!(ui, r.lbl => <span>{imp.name.clone()}</span>);
		}
		if imp.xrefs > 0 {
			ui!(ui, r.xref_slot =>
				<span class="da-chip" title={format!("{} cross-references", imp.xrefs)}>
					{format!("{}x", imp.xrefs)}
				</span>
			);
		}
		let ea = imp.ea;
		let menu_name = imp.name.clone();
		ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, ea);
		});
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.stop();
			ev.prevent();
			super::menus::symbol_row(app, id, ev.x, ev.y, ea, menu_name.clone());
		});
	}

	render_list_footer(ui, host, shown, total);
}

fn render_exports(ui: &mut Ui<Tern>, host: NodeId, view: &DisasmView, id: u64) {
	let q = view.sidebar.filter.trim().to_ascii_lowercase();
	let client_filter = !q.is_empty() && view.phase != BackendPhase::Ready;

	let mut rows: Vec<&ExportInfo> = view
		.sidebar
		.exports
		.iter()
		.filter(|exp| {
			if !client_filter {
				return true;
			}
			exp.name.to_ascii_lowercase().contains(&q)
				|| exp
					.forwarder
					.as_deref()
					.is_some_and(|f| f.to_ascii_lowercase().contains(&q))
				|| format!("0x{:x}", exp.ea).contains(&q)
		})
		.collect();

	match view.sidebar.sort {
		ListSort::Address | ListSort::SizeDesc | ListSort::XrefsDesc => {
			rows.sort_by_key(|e| e.ea);
		},
		ListSort::Name => rows.sort_by(|a, b| a.name.cmp(&b.name)),
	}

	let total = if client_filter {
		rows.len() as u64
	} else {
		view.sidebar.exports_total.max(rows.len() as u64)
	};
	let shown = rows.len().min(MAX_VISIBLE_ROWS);

	if shown == 0 {
		render_empty_list(ui, host, "No matching exports.");
		return;
	}

	for exp in rows.into_iter().take(MAX_VISIBLE_ROWS) {
		let ea_str = view.fmt_ea(exp.ea);
		let tip = match &exp.forwarder {
			Some(fwd) => format!("{} -> {fwd}", exp.name),
			None => exp.name.clone(),
		};
		let r = ui!(ui, host =>
			<div class="da-row" title={tip}>
				<span class="da-row-main">
					<span class="da-row-lbl">{exp.name.clone()}</span>
					<span ref=extra class="da-row-chips"/>
				</span>
				<span class="da-row-meta">
					<span class="da-row-ea">{ea_str}</span>
				</span>
			</div>
		);
		if let Some(ord) = exp.ordinal {
			ui!(ui, r.extra => <span class="da-chip">{format!("#{ord}")}</span>);
		}
		if let Some(fwd) = &exp.forwarder {
			ui!(ui, r.extra => <span class="da-chip">{format!("→ {fwd}")}</span>);
		}
		let ea = exp.ea;
		let menu_name = exp.name.clone();
		ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, ea);
		});
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.stop();
			ev.prevent();
			super::menus::symbol_row(app, id, ev.x, ev.y, ea, menu_name.clone());
		});
	}

	render_list_footer(ui, host, shown, total);
}

fn render_segments(ui: &mut Ui<Tern>, host: NodeId, view: &DisasmView, id: u64) {
	let q = view.sidebar.filter.trim().to_ascii_lowercase();
	let mut rows: Vec<&SegmentInfo> = view
		.sidebar
		.segments
		.iter()
		.filter(|s| {
			q.is_empty()
				|| s.name.to_ascii_lowercase().contains(&q)
				|| s.class.to_ascii_lowercase().contains(&q)
				|| s.perm.to_ascii_lowercase().contains(&q)
				|| format!("0x{:x}", s.start_ea).contains(&q)
		})
		.collect();

	match view.sidebar.sort {
		ListSort::Address | ListSort::XrefsDesc => rows.sort_by_key(|s| s.start_ea),
		ListSort::Name => rows.sort_by(|a, b| a.name.cmp(&b.name)),
		ListSort::SizeDesc => {
			rows.sort_by(|a, b| {
				b.end_ea
					.saturating_sub(b.start_ea)
					.cmp(&a.end_ea.saturating_sub(a.start_ea))
			});
		},
	}

	let total = rows.len() as u64;
	let shown = rows.len().min(MAX_VISIBLE_ROWS);

	if shown == 0 {
		render_empty_list(ui, host, "No matching segments.");
		return;
	}

	for seg in rows.into_iter().take(MAX_VISIBLE_ROWS) {
		let is_cur = view.cursor_ea >= seg.start_ea && view.cursor_ea < seg.end_ea;
		let range = format!("{}..{}", view.fmt_ea(seg.start_ea), view.fmt_ea(seg.end_ea));
		let perm = if seg.perm.is_empty() {
			"---"
		} else {
			seg.perm.as_str()
		};
		let is_exec = perm.contains('x');
		let is_write = !is_exec && perm.contains('w');
		let r = ui!(ui, host =>
			<div class="da-row" class:on={is_cur} title={format!("{} ({range}) {perm} {}", seg.name, seg.class)}>
				<span class="da-row-main">
					<span class="da-row-lbl">{seg.name.clone()}</span>
					<span class="da-chip" class:da-perm-x={is_exec} class:da-perm-w={is_write}>
						{perm.to_owned()}
					</span>
					<span ref=cls_slot/>
				</span>
				<span class="da-row-meta">
					<span class="da-row-ea">{range}</span>
				</span>
			</div>
		);
		if !seg.class.is_empty() {
			ui!(ui, r.cls_slot => <span class="da-chip">{seg.class.clone()}</span>);
		}
		let start = seg.start_ea;
		let menu_name = seg.name.clone();
		ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, start);
		});
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.stop();
			ev.prevent();
			super::menus::symbol_row(app, id, ev.x, ev.y, start, menu_name.clone());
		});
	}

	render_list_footer(ui, host, shown, total);
}

fn render_bookmarks(
	ui: &mut Ui<Tern>,
	host: NodeId,
	view: &DisasmView,
	block: &DisasmBlock,
	id: u64,
) {
	let q = view.sidebar.filter.trim().to_ascii_lowercase();
	let rows: Vec<_> = block
		.bookmarks
		.iter()
		.filter(|b| {
			q.is_empty()
				|| b.note.to_ascii_lowercase().contains(&q)
				|| format!("0x{:x}", b.ea).contains(&q)
		})
		.collect();

	let total = rows.len() as u64;
	let shown = rows.len().min(MAX_VISIBLE_ROWS);

	if shown == 0 {
		render_empty_list(ui, host, "No bookmarks yet. Press M to bookmark the current EA.");
		return;
	}

	for bm in rows.into_iter().take(MAX_VISIBLE_ROWS) {
		let ea = bm.ea;
		let ea_str = view.fmt_ea(ea);
		let r = ui!(ui, host =>
			<div class="da-row" title={format!("{} ({ea_str})", bm.note)}>
				<span class="da-row-main">
					<span class="da-row-lbl">{bm.note.clone()}</span>
				</span>
				<span class="da-row-meta">
					<span class="da-row-ea">{ea_str}</span>
					<button ref=del class="da-row-del" title="Remove bookmark" aria-label="Remove bookmark">
						<i:x/>
					</button>
				</span>
			</div>
		);
		let menu_note = bm.note.clone();
		ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, ea);
		});
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.stop();
			ev.prevent();
			super::menus::bookmark_row(app, id, ev.x, ev.y, ea, menu_note.clone());
		});
		ui.on(r.del, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			super::toggle_bookmark(app, id, ea);
		});
	}

	render_list_footer(ui, host, shown, total);
}

fn render_empty_list(ui: &mut Ui<Tern>, host: NodeId, msg: &str) {
	ui!(ui, host =>
		<div class="da-side-empty">{msg.to_owned()}</div>
	);
}

fn render_list_footer(ui: &mut Ui<Tern>, host: NodeId, shown: usize, total: u64) {
	ui!(ui, host =>
		<div class="da-side-foot">{format!("Showing {shown} of {total}")}</div>
	);
}

fn on_filter_changed(app: &mut Tern, id: u64, q: String) {
	let tab = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.map_or(SideTab::Functions, |b| b.side_tab);
	if let Some(view) = app.stage.disasm_mut(id) {
		view.sidebar.filter = q;
		view.sidebar.filter_seq = view.sidebar.filter_seq.wrapping_add(1);
		view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
	}
	dispatch_tab_query(app, id, tab);
	app.render();
}

fn cycle_sort(app: &mut Tern, id: u64) {
	let tab = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.map_or(SideTab::Functions, |b| b.side_tab);
	if let Some(view) = app.stage.disasm_mut(id) {
		view.sidebar.sort = match view.sidebar.sort {
			ListSort::Address => ListSort::Name,
			ListSort::Name => ListSort::SizeDesc,
			ListSort::SizeDesc => ListSort::XrefsDesc,
			ListSort::XrefsDesc => ListSort::Address,
		};
		view.sidebar.filter_seq = view.sidebar.filter_seq.wrapping_add(1);
		view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
	}
	dispatch_tab_query(app, id, tab);
	app.render();
}

fn dispatch_tab_query(app: &mut Tern, id: u64, tab: SideTab) {
	let Some((ready, filter, seq, sort)) = app.stage.disasm(id).map(|v| {
		(
			v.phase == BackendPhase::Ready,
			(!v.sidebar.filter.trim().is_empty()).then(|| v.sidebar.filter.trim().to_owned()),
			v.sidebar.filter_seq,
			v.sidebar.sort,
		)
	}) else {
		return;
	};
	if !ready {
		return;
	}
	match tab {
		SideTab::Functions => {
			super::submit_op(
				app,
				id,
				DisasmOp::ListFunctions { offset: 0, limit: MAX_VISIBLE_ROWS as u32, filter, sort },
				PendingKind::Functions { filter_seq: seq },
			);
		},
		SideTab::Strings => {
			super::submit_op(
				app,
				id,
				DisasmOp::ListStrings { offset: 0, limit: MAX_VISIBLE_ROWS as u32, filter, sort },
				PendingKind::Strings { filter_seq: seq },
			);
		},
		SideTab::Types => {
			super::submit_op(
				app,
				id,
				DisasmOp::ListTypes { offset: 0, limit: MAX_VISIBLE_ROWS as u32, filter },
				PendingKind::Types { filter_seq: seq },
			);
		},
		SideTab::Imports => {
			super::submit_op(
				app,
				id,
				DisasmOp::ListImports { offset: 0, limit: MAX_VISIBLE_ROWS as u32, filter },
				PendingKind::Imports { filter_seq: seq },
			);
		},
		SideTab::Exports => {
			super::submit_op(
				app,
				id,
				DisasmOp::ListExports { offset: 0, limit: MAX_VISIBLE_ROWS as u32, filter },
				PendingKind::Exports { filter_seq: seq },
			);
		},
		SideTab::Segments | SideTab::Bookmarks => {},
	}
}

fn jump_first_match(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(Pane::disasm).cloned() else {
		return;
	};
	let target = app.stage.disasm(id).and_then(|view| {
		let q = view.sidebar.filter.trim().to_ascii_lowercase();
		match block.side_tab {
			SideTab::Functions => view
				.sidebar
				.functions
				.iter()
				.find(|f| {
					q.is_empty()
						|| f.name.to_ascii_lowercase().contains(&q)
						|| f
							.demangled
							.as_deref()
							.is_some_and(|d| d.to_ascii_lowercase().contains(&q))
				})
				.map(|f| f.ea),
			SideTab::Strings => view
				.sidebar
				.strings
				.iter()
				.find(|s| q.is_empty() || s.text.to_ascii_lowercase().contains(&q))
				.map(|s| s.ea),
			SideTab::Imports => view
				.sidebar
				.imports
				.iter()
				.find(|i| {
					q.is_empty()
						|| i.name.to_ascii_lowercase().contains(&q)
						|| i.module.to_ascii_lowercase().contains(&q)
				})
				.map(|i| i.ea),
			SideTab::Exports => view
				.sidebar
				.exports
				.iter()
				.find(|e| q.is_empty() || e.name.to_ascii_lowercase().contains(&q))
				.map(|e| e.ea),
			SideTab::Segments => view
				.sidebar
				.segments
				.iter()
				.find(|s| q.is_empty() || s.name.to_ascii_lowercase().contains(&q))
				.map(|s| s.start_ea),
			SideTab::Bookmarks => block
				.bookmarks
				.iter()
				.find(|b| q.is_empty() || b.note.to_ascii_lowercase().contains(&q))
				.map(|b| b.ea),
			SideTab::Types => None,
		}
	});
	if let Some(ea) = target {
		super::jump_to(app, id, ea);
	}
}

fn tab_count(view: &DisasmView, block: &DisasmBlock, tab: SideTab) -> u64 {
	match tab {
		SideTab::Functions => view.meta.counts.functions.max(view.sidebar.functions_total),
		SideTab::Strings => view.meta.counts.strings.max(view.sidebar.strings_total),
		SideTab::Types => view.meta.counts.types.max(view.sidebar.types_total),
		SideTab::Imports => view.meta.counts.imports.max(view.sidebar.imports_total),
		SideTab::Exports => view.meta.counts.exports.max(view.sidebar.exports_total),
		SideTab::Segments => view
			.meta
			.counts
			.segments
			.max(view.sidebar.segments.len() as u64),
		SideTab::Bookmarks => block.bookmarks.len() as u64,
	}
}

const fn sort_label(sort: ListSort) -> &'static str {
	match sort {
		ListSort::Address => "Addr",
		ListSort::Name => "Name",
		ListSort::SizeDesc => "Size",
		ListSort::XrefsDesc => "Xrefs",
	}
}

const fn type_kind_label(kind: TypeKind) -> &'static str {
	match kind {
		TypeKind::Struct => "struct",
		TypeKind::Union => "union",
		TypeKind::Enum => "enum",
		TypeKind::Typedef => "typedef",
	}
}

fn sort_functions(rows: &mut [&FunctionInfo], sort: ListSort) {
	match sort {
		ListSort::Address => rows.sort_by_key(|f| f.ea),
		ListSort::Name => rows.sort_by(|a, b| a.name.cmp(&b.name)),
		ListSort::SizeDesc => rows.sort_by(|a, b| b.size.cmp(&a.size).then(a.ea.cmp(&b.ea))),
		ListSort::XrefsDesc => rows.sort_by(|a, b| b.xrefs.cmp(&a.xrefs).then(a.ea.cmp(&b.ea))),
	}
}

fn sort_strings(rows: &mut [&StringInfo], sort: ListSort) {
	match sort {
		ListSort::Address => rows.sort_by_key(|s| s.ea),
		ListSort::Name => rows.sort_by(|a, b| a.text.cmp(&b.text)),
		ListSort::SizeDesc => rows.sort_by(|a, b| b.len.cmp(&a.len).then(a.ea.cmp(&b.ea))),
		ListSort::XrefsDesc => rows.sort_by(|a, b| b.xrefs.cmp(&a.xrefs).then(a.ea.cmp(&b.ea))),
	}
}

fn format_bytes(bytes: u64) -> String {
	if bytes >= 1024 * 1024 {
		format!("{:.1}M", bytes as f64 / (1024.0 * 1024.0))
	} else if bytes >= 1024 {
		format!("{:.1}K", bytes as f64 / 1024.0)
	} else {
		format!("{bytes}B")
	}
}

fn format_compact_count(n: u64) -> String {
	if n >= 1_000_000 {
		format!("{:.1}M", n as f64 / 1_000_000.0)
	} else if n >= 10_000 {
		format!("{}K", n / 1_000)
	} else {
		n.to_string()
	}
}

fn escape_string_preview(s: &str, max_chars: usize) -> String {
	let mut out = String::with_capacity(s.len().min(max_chars) + 2);
	out.push('"');
	let mut count = 0;
	for ch in s.chars() {
		if count >= max_chars {
			out.push('…');
			break;
		}
		match ch {
			'\n' => out.push_str("\\n"),
			'\r' => out.push_str("\\r"),
			'\t' => out.push_str("\\t"),
			'\0' => out.push_str("\\0"),
			'"' => out.push_str("\\\""),
			'\\' => out.push_str("\\\\"),
			c if c.is_control() => {
				let _ = std::fmt::Write::write_fmt(&mut out, format_args!("\\x{:02x}", c as u32));
			},
			c => out.push(c),
		}
		count += 1;
	}
	out.push('"');
	out
}
