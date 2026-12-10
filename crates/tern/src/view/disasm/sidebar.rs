//! Left docked Navigator sidebar for `DisasmBlock`.
//!
//! Houses all 10 IDA-style binary tables (`Funcs · Names · Strings · Types ·
//! Imports · Exports · Segs · Marks · Problems · Libs`) with a collapsible
//! 44px icon rail (`.da-side-rail`), live server-side or static filtering,
//! multi-key sorting, Load More pagination, keyboard navigation, an inline
//! Type Layout Inspector + C Declaration editor, Type Library / FLIRT Signature
//! controls, and persistent address bookmarks.

use stencil_disasm::{
	DisasmOp, ExportInfo, FunctionInfo, ImportInfo, ListSort, NameInfo, ProblemInfo, SegmentInfo,
	StringInfo, TypeDetail, TypeKind, TypeSummary, static_list_names,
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

/// Default page size for paginated tables and increment for "Load more".
const PAGE_SIZE: usize = 500;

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
					<button ref=collapse_btn class="btn sm quiet da-side-collapse"
						title="Cycle sidebar: Full / Rail / Hidden ([)"
						aria-label="Cycle sidebar visibility">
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
			let need_static = app
				.stage
				.disasm(id)
				.is_some_and(|v| v.phase != BackendPhase::Ready && tab == SideTab::Names);
			if need_static {
				dispatch_tab_query(app, id, tab, PAGE_SIZE as u32);
			}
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
			Key::Down => {
				ev.stop();
				ev.prevent();
				step_selection(app, id, 1);
			},
			Key::Up => {
				ev.stop();
				ev.prevent();
				step_selection(app, id, -1);
			},
			Key::Enter => {
				ev.stop();
				ev.prevent();
				jump_selected_match(app, id);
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

	// Cycle sidebar mode (Full -> Rail -> Hidden -> Full).
	ui.on(r.collapse_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::cycle_sidebar(app, id);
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

	// Lazily hydrate static Names list on first view in static mode.
	if block.side_tab == SideTab::Names
		&& view.phase != BackendPhase::Ready
		&& view.names.items.is_empty()
		&& let Some(snap) = &view.static_snap
	{
		let filter = (!view.sidebar.filter.trim().is_empty()).then_some(view.sidebar.filter.trim());
		view.names = static_list_names(snap, 0, PAGE_SIZE as u32, filter, view.sidebar.sort);
	}

	let sig = stencil_hash::hash((
		(
			view.sidebar.rev,
			block.side_tab as u8,
			block.side_collapsed,
			block.side_hidden,
			block.demangle,
			view.current_func_ea,
			view.cursor_ea,
			block.bookmarks.len(),
			view.sidebar.selected_idx,
		),
		(
			view.meta.counts.functions,
			view.meta.counts.names,
			view.meta.counts.strings,
			view.meta.counts.types,
			view.meta.counts.imports,
			view.meta.counts.exports,
			view.meta.counts.problems,
			view.sidebar.sort as u8,
		),
		(
			view.names.items.len(),
			view.names.total,
			view.problems.items.len(),
			view.problems.total,
			view.type_libs.len(),
			view.signatures.len(),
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

	if block.side_collapsed || block.side_hidden {
		return;
	}

	// Render compact 10-tab scrollable strip with tabular counts.
	render_tabs(ui, tabs_row, view, block, id);

	// Render active tab's list rows.
	ui.clear_children(list_host);
	match block.side_tab {
		SideTab::Functions => render_functions(ui, list_host, view, block, id),
		SideTab::Names => render_names(ui, list_host, view, block, id),
		SideTab::Strings => render_strings(ui, list_host, view, id),
		SideTab::Types => render_types(ui, list_host, view, id),
		SideTab::Imports => render_imports(ui, list_host, view, id),
		SideTab::Exports => render_exports(ui, list_host, view, id),
		SideTab::Segments => render_segments(ui, list_host, view, id),
		SideTab::Bookmarks => render_bookmarks(ui, list_host, view, block, id),
		SideTab::Problems => render_problems(ui, list_host, view, id),
		SideTab::Libs => render_libs(ui, list_host, view, id),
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
		SideTab::Names => {
			ui!(ui, rail =>
				<button class="da-rail-btn" title={tip} aria-label={tip}><i:tag/></button>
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
		SideTab::Problems => {
			ui!(ui, rail =>
				<button class="da-rail-btn" title={tip} aria-label={tip}><i:warn/></button>
			)
			.root
		},
		SideTab::Libs => {
			ui!(ui, rail =>
				<button class="da-rail-btn" title={tip} aria-label={tip}><i:database/></button>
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
			let (has_filter, static_names) = app.stage.disasm_mut(id).map_or((false, false), |v| {
				v.sidebar.selected_idx = 0;
				(!v.sidebar.filter.is_empty(), v.phase != BackendPhase::Ready && tab == SideTab::Names)
			});
			if has_filter || static_names {
				dispatch_tab_query(app, id, tab, PAGE_SIZE as u32);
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
	let shown = rows.len();

	if shown == 0 {
		render_empty_list(ui, host, "No matching functions.");
		return;
	}

	let loaded_len = view.sidebar.functions.len();
	for (idx, f) in rows.into_iter().enumerate() {
		let display = if block.demangle {
			f.demangled.as_deref().unwrap_or(&f.name)
		} else {
			f.name.as_str()
		};
		let is_cur =
			view.current_func_ea == Some(f.ea) || (!q.is_empty() && idx == view.sidebar.selected_idx);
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

	render_list_footer(
		ui,
		host,
		shown,
		total,
		(!client_filter).then_some((id, SideTab::Functions, loaded_len)),
	);
}

fn render_names(ui: &mut Ui<Tern>, host: NodeId, view: &DisasmView, block: &DisasmBlock, id: u64) {
	let q = view.sidebar.filter.trim().to_ascii_lowercase();
	let client_filter = !q.is_empty() && view.phase != BackendPhase::Ready;

	let rows: Vec<&NameInfo> = view
		.names
		.items
		.iter()
		.filter(|n| {
			if !client_filter {
				return true;
			}
			n.name.to_ascii_lowercase().contains(&q)
				|| n
					.demangled
					.as_deref()
					.is_some_and(|d| d.to_ascii_lowercase().contains(&q))
				|| n.seg.to_ascii_lowercase().contains(&q)
				|| n.kind.to_ascii_lowercase().contains(&q)
				|| format!("0x{:x}", n.ea).contains(&q)
		})
		.collect();

	let total = if client_filter {
		rows.len() as u64
	} else {
		view.names.total.max(rows.len() as u64)
	};
	let shown = rows.len();

	if shown == 0 {
		render_empty_list(ui, host, "No matching names.");
		return;
	}

	let loaded_len = view.names.items.len();
	for (idx, n) in rows.into_iter().enumerate() {
		let is_cur = view.cursor_ea == n.ea || (!q.is_empty() && idx == view.sidebar.selected_idx);
		let kind_badge = short_name_kind(&n.kind);
		let ea_str = view.fmt_ea(n.ea);
		let dem_sub = n
			.demangled
			.as_deref()
			.filter(|d| block.demangle && !d.is_empty() && *d != n.name.as_str());
		let tip = match dem_sub {
			Some(dem) => format!("{} — {dem} ({ea_str})", n.name),
			None => format!("{} ({ea_str})", n.name),
		};
		let r = ui!(ui, host =>
			<div class="da-row" class:on={is_cur} title={tip}>
				<span class="da-row-main">
					<span class="da-chip">{kind_badge.to_owned()}</span>
					<span class="da-row-lbl">{n.name.clone()}</span>
				</span>
				<span ref=sub_slot/>
				<span class="da-row-meta">
					<span ref=seg_slot/>
					<span class="da-row-ea">{ea_str}</span>
				</span>
			</div>
		);
		if let Some(dem) = dem_sub {
			ui!(ui, r.sub_slot =>
				<span class="da-row-meta">
					<span class="da-row-lbl">{dem.to_owned()}</span>
				</span>
			);
		}
		if !n.seg.is_empty() {
			ui!(ui, r.seg_slot => <span class="da-chip">{n.seg.clone()}</span>);
		}
		let ea = n.ea;
		let menu_name = n.name.clone();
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

	render_list_footer(
		ui,
		host,
		shown,
		total,
		(!client_filter).then_some((id, SideTab::Names, loaded_len)),
	);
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
	let shown = rows.len();

	if shown == 0 {
		render_empty_list(ui, host, "No matching strings.");
		return;
	}

	let loaded_len = view.sidebar.strings.len();
	for (idx, s) in rows.into_iter().enumerate() {
		let is_cur = view.cursor_ea == s.ea || (!q.is_empty() && idx == view.sidebar.selected_idx);
		let preview = escape_string_preview(&s.text, 96);
		let ea_str = view.fmt_ea(s.ea);
		let enc = if s.encoding.is_empty() {
			"ascii"
		} else {
			s.encoding.as_str()
		};
		let r = ui!(ui, host =>
			<div class="da-row" class:on={is_cur} title={s.text.clone()}>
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

	render_list_footer(
		ui,
		host,
		shown,
		total,
		(!client_filter).then_some((id, SideTab::Strings, loaded_len)),
	);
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
	let shown = rows.len();

	if shown == 0 {
		render_empty_list(ui, host, "No local types loaded.");
		return;
	}

	let loaded_len = view.sidebar.types.len();
	let active_name = view.sidebar.selected_type.as_ref().map(|d| d.name.as_str());

	for t in rows {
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

	render_list_footer(
		ui,
		host,
		shown,
		total,
		(!client_filter).then_some((id, SideTab::Types, loaded_len)),
	);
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
	let shown = rows.len();

	if shown == 0 {
		render_empty_list(ui, host, "No matching imports.");
		return;
	}

	let loaded_len = view.sidebar.imports.len();
	for (idx, imp) in rows.into_iter().enumerate() {
		let is_cur = view.cursor_ea == imp.ea || (!q.is_empty() && idx == view.sidebar.selected_idx);
		let full = if imp.module.is_empty() {
			imp.name.clone()
		} else {
			format!("{}!{}", imp.module, imp.name)
		};
		let ea_str = view.fmt_ea(imp.ea);
		let r = ui!(ui, host =>
			<div class="da-row" class:on={is_cur} title={full.clone()}>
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

	render_list_footer(
		ui,
		host,
		shown,
		total,
		(!client_filter).then_some((id, SideTab::Imports, loaded_len)),
	);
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
	let shown = rows.len();

	if shown == 0 {
		render_empty_list(ui, host, "No matching exports.");
		return;
	}

	let loaded_len = view.sidebar.exports.len();
	for (idx, exp) in rows.into_iter().enumerate() {
		let is_cur = view.cursor_ea == exp.ea || (!q.is_empty() && idx == view.sidebar.selected_idx);
		let ea_str = view.fmt_ea(exp.ea);
		let tip = match &exp.forwarder {
			Some(fwd) => format!("{} -> {fwd}", exp.name),
			None => exp.name.clone(),
		};
		let r = ui!(ui, host =>
			<div class="da-row" class:on={is_cur} title={tip}>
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

	render_list_footer(
		ui,
		host,
		shown,
		total,
		(!client_filter).then_some((id, SideTab::Exports, loaded_len)),
	);
}

fn render_segments(ui: &mut Ui<Tern>, host: NodeId, view: &DisasmView, id: u64) {
	// Header action bar with Rebase program button.
	let bar = ui!(ui, host =>
		<div class="da-types-bar">
			<span class="da-types-bar-lbl">{"Segments"}</span>
			<button ref=rebase_btn class="btn sm quiet" title="Rebase loaded program by signed delta">
				{"Rebase…"}
			</button>
		</div>
	);
	ui.on(bar.rebase_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::open_modal(app, id, ActiveModal::RebaseProgram { delta_hex: String::from("0x0") });
	});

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
	let shown = rows.len();

	if shown == 0 {
		render_empty_list(ui, host, "No matching segments.");
		return;
	}

	for seg in rows {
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
					<button ref=edit_btn class="da-row-del" title="Edit segment" aria-label="Edit segment">
						<i:pen/>
					</button>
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
		ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, start);
		});
		ui.on(r.edit_btn, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			super::open_edit_segment_modal(app, id, start);
		});
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.stop();
			ev.prevent();
			super::open_edit_segment_modal(app, id, start);
		});
	}

	render_list_footer(ui, host, shown, total, None);
}

fn render_bookmarks(
	ui: &mut Ui<Tern>,
	host: NodeId,
	view: &DisasmView,
	block: &DisasmBlock,
	id: u64,
) {
	// Top action bar with "+ Add (Alt+M)" button.
	let cur_ea = view.cursor_ea;
	let cur_note = block
		.bookmarks
		.iter()
		.find(|b| b.ea == cur_ea)
		.map(|b| b.note.clone())
		.or_else(|| view.symbol_at(cur_ea))
		.unwrap_or_default();
	let bar = ui!(ui, host =>
		<div class="da-types-bar">
			<span class="da-types-bar-lbl">{"Bookmarks"}</span>
			<button ref=add_btn class="btn sm tint" title="Add or edit bookmark at current EA (Alt+M)">
				<i:plus/><span>{"Add (Alt+M)"}</span>
			</button>
		</div>
	);
	ui.on(bar.add_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::open_modal(app, id, ActiveModal::BookmarkNote {
			ea:   cur_ea,
			note: cur_note.clone(),
		});
	});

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
	let shown = rows.len();

	if shown == 0 {
		render_empty_list(ui, host, "No bookmarks yet. Press M or Alt+M to bookmark the current EA.");
		return;
	}

	for bm in rows {
		let ea = bm.ea;
		let ea_str = view.fmt_ea(ea);
		let r = ui!(ui, host =>
			<div class="da-row" class:on={view.cursor_ea == ea} title={format!("{} ({ea_str})", bm.note)}>
				<span class="da-row-main">
					<span class="da-row-lbl">{bm.note.clone()}</span>
				</span>
				<span class="da-row-meta">
					<span class="da-row-ea">{ea_str}</span>
					<button ref=edit class="da-row-del" title="Edit bookmark note" aria-label="Edit bookmark note">
						<i:pen/>
					</button>
					<button ref=del class="da-row-del" title="Remove bookmark" aria-label="Remove bookmark">
						<i:x/>
					</button>
				</span>
			</div>
		);
		let menu_note = bm.note.clone();
		let edit_note = bm.note.clone();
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
		ui.on(r.edit, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			super::open_modal(app, id, ActiveModal::BookmarkNote { ea, note: edit_note.clone() });
		});
		ui.on(r.del, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			super::toggle_bookmark(app, id, ea);
		});
	}

	render_list_footer(ui, host, shown, total, None);
}

fn render_problems(ui: &mut Ui<Tern>, host: NodeId, view: &DisasmView, id: u64) {
	let q = view.sidebar.filter.trim().to_ascii_lowercase();
	let client_filter = !q.is_empty();

	let rows: Vec<&ProblemInfo> = view
		.problems
		.items
		.iter()
		.filter(|p| {
			if !client_filter {
				return true;
			}
			p.kind.to_ascii_lowercase().contains(&q)
				|| p.description.to_ascii_lowercase().contains(&q)
				|| p.seg.to_ascii_lowercase().contains(&q)
				|| format!("0x{:x}", p.ea).contains(&q)
		})
		.collect();

	let total = if client_filter {
		rows.len() as u64
	} else {
		view.problems.total.max(rows.len() as u64)
	};
	let shown = rows.len();

	if shown == 0 {
		render_empty_list(ui, host, "No analysis problems reported.");
		return;
	}

	let loaded_len = view.problems.items.len();
	for (idx, p) in rows.into_iter().enumerate() {
		let is_cur = view.cursor_ea == p.ea || (!q.is_empty() && idx == view.sidebar.selected_idx);
		let kind_lbl = if p.kind.is_empty() {
			"PROBLEM"
		} else {
			p.kind.as_str()
		};
		let desc = if p.description.is_empty() {
			kind_lbl
		} else {
			p.description.as_str()
		};
		let ea_str = view.fmt_ea(p.ea);
		let tip = format!("[{kind_lbl}] {desc} ({ea_str})");
		let r = ui!(ui, host =>
			<div class="da-row" class:on={is_cur} title={tip}>
				<span class="da-row-main">
					<span class="da-chip da-perm-w">{kind_lbl.to_owned()}</span>
					<span class="da-row-lbl">{desc.to_owned()}</span>
				</span>
				<span class="da-row-meta">
					<span ref=seg_slot/>
					<span class="da-row-ea">{ea_str}</span>
				</span>
			</div>
		);
		if !p.seg.is_empty() {
			ui!(ui, r.seg_slot => <span class="da-chip">{p.seg.clone()}</span>);
		}
		let ea = p.ea;
		let menu_label = desc.to_owned();
		ui.on(r.root, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, ea);
		});
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.stop();
			ev.prevent();
			super::menus::symbol_row(app, id, ev.x, ev.y, ea, menu_label.clone());
		});
	}

	render_list_footer(
		ui,
		host,
		shown,
		total,
		(!client_filter).then_some((id, SideTab::Problems, loaded_len)),
	);
}

fn render_libs(ui: &mut Ui<Tern>, host: NodeId, view: &DisasmView, id: u64) {
	let q = view.sidebar.filter.trim().to_ascii_lowercase();

	// Section 1: Type Libraries (Shift+F11)
	let til_bar = ui!(ui, host =>
		<div class="da-types-bar">
			<span class="da-types-bar-lbl">
				{format!("Type Libraries ({})", view.type_libs.len())}
			</span>
			<button ref=refresh_btn class="btn sm quiet" title="Refresh type libraries & signatures">
				<i:refresh/>
			</button>
		</div>
	);
	ui.on(til_bar.refresh_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::submit_op(app, id, DisasmOp::ListTypeLibs, PendingKind::TypeLibs);
		super::submit_op(app, id, DisasmOp::ListSignatures, PendingKind::Signatures);
	});

	let til_load_row = ui!(ui, host =>
		<div class="da-types-bar">
			<input ref=til_in class="da-side-filter da-mono" autocomplete="off" spellcheck="false"
				placeholder="TIL name (e.g. gnulnx_x64)…"/>
			<button ref=load_btn class="btn sm tint" title="Load type library by name">
				<i:plus/><span>{"Load TIL"}</span>
			</button>
		</div>
	);
	let til_input_node = til_load_row.til_in;
	ui.on(til_input_node, EventKind::KeyDown, move |app: &mut Tern, ev| {
		let Some(key_ev) = ev.as_key() else {
			return;
		};
		match key_ev.key {
			Key::Enter => {
				ev.stop();
				ev.prevent();
				let name = app.ui.input_value(til_input_node).trim().to_owned();
				if !name.is_empty() {
					app.ui.set_input_value(til_input_node, "");
					super::submit_op(app, id, DisasmOp::LoadTypeLib { name }, PendingKind::Mutation);
					super::submit_op(app, id, DisasmOp::ListTypeLibs, PendingKind::TypeLibs);
				}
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
	ui.on(til_load_row.load_btn, EventKind::Click, move |app: &mut Tern, _| {
		let name = app.ui.input_value(til_input_node).trim().to_owned();
		if name.is_empty() {
			app.ui.focus(til_input_node);
			return;
		}
		app.ui.set_input_value(til_input_node, "");
		super::submit_op(app, id, DisasmOp::LoadTypeLib { name }, PendingKind::Mutation);
		super::submit_op(app, id, DisasmOp::ListTypeLibs, PendingKind::TypeLibs);
	});

	let filtered_tils: Vec<_> = view
		.type_libs
		.iter()
		.filter(|tl| {
			q.is_empty()
				|| tl.name.to_ascii_lowercase().contains(&q)
				|| tl.description.to_ascii_lowercase().contains(&q)
		})
		.collect();

	if filtered_tils.is_empty() {
		render_empty_list(ui, host, "No type libraries listed.");
	} else {
		for tl in filtered_tils {
			let tip = if tl.description.is_empty() {
				tl.name.clone()
			} else {
				format!("{} — {}", tl.name, tl.description)
			};
			let types_lbl = format!("{} types", format_compact_count(tl.types_count));
			let r = ui!(ui, host =>
				<div class="da-row" title={tip}>
					<span class="da-row-main">
						<span class="da-row-lbl">{tl.name.clone()}</span>
						<span ref=badge_slot class="da-row-chips"/>
					</span>
					<span class="da-row-meta">
						<span ref=desc_slot class="da-row-lbl"/>
						<span class="da-row-sz">{types_lbl}</span>
					</span>
				</div>
			);
			if !tl.description.is_empty() {
				ui.set_text(r.desc_slot, &tl.description);
			}
			if tl.loaded {
				ui!(ui, r.badge_slot => <span class="da-chip da-perm-x">{"loaded"}</span>);
			} else {
				let til_name = tl.name.clone();
				let load_b = ui!(ui, r.badge_slot =>
					<button class="btn sm quiet" title="Load this type library">{"Load"}</button>
				)
				.root;
				ui.on(load_b, EventKind::Click, move |app: &mut Tern, ev| {
					ev.stop();
					super::submit_op(
						app,
						id,
						DisasmOp::LoadTypeLib { name: til_name.clone() },
						PendingKind::Mutation,
					);
					super::submit_op(app, id, DisasmOp::ListTypeLibs, PendingKind::TypeLibs);
				});
			}
		}
	}

	// Section 2: FLIRT Signatures (Shift+F5)
	ui!(ui, host =>
		<div class="da-types-bar">
			<span class="da-types-bar-lbl">
				{format!("FLIRT Signatures ({})", view.signatures.len())}
			</span>
		</div>
	);

	let filtered_sigs: Vec<_> = view
		.signatures
		.iter()
		.filter(|sig| {
			q.is_empty()
				|| sig.name.to_ascii_lowercase().contains(&q)
				|| sig.library.to_ascii_lowercase().contains(&q)
				|| sig.state.to_ascii_lowercase().contains(&q)
		})
		.collect();

	if filtered_sigs.is_empty() {
		render_empty_list(ui, host, "No FLIRT signatures listed.");
	} else {
		for sig in filtered_sigs {
			let applied = sig.state.eq_ignore_ascii_case("applied");
			let state_lbl = if sig.state.is_empty() {
				"available"
			} else {
				sig.state.as_str()
			};
			let matches_lbl = format!("{} matches", sig.matches);
			let tip = if sig.library.is_empty() {
				sig.name.clone()
			} else {
				format!("{} — {}", sig.name, sig.library)
			};
			let r = ui!(ui, host =>
				<div class="da-row" title={tip}>
					<span class="da-row-main">
						<span class="da-row-lbl">{sig.name.clone()}</span>
						<span class="da-chip" class:da-perm-x={applied}>{state_lbl.to_owned()}</span>
						<span ref=act_slot class="da-row-chips"/>
					</span>
					<span class="da-row-meta">
						<span ref=lib_slot class="da-row-lbl"/>
						<span class="da-row-sz">{matches_lbl}</span>
					</span>
				</div>
			);
			if !sig.library.is_empty() {
				ui.set_text(r.lib_slot, &sig.library);
			}
			let sig_name = sig.name.clone();
			let apply_b = ui!(ui, r.act_slot =>
				<button class="btn sm quiet" title="Apply FLIRT signature">{"Apply"}</button>
			)
			.root;
			ui.on(apply_b, EventKind::Click, move |app: &mut Tern, ev| {
				ev.stop();
				super::submit_op(
					app,
					id,
					DisasmOp::ApplySignature { name: sig_name.clone() },
					PendingKind::Mutation,
				);
				super::submit_op(app, id, DisasmOp::ListSignatures, PendingKind::Signatures);
			});
		}
	}
}

fn render_empty_list(ui: &mut Ui<Tern>, host: NodeId, msg: &str) {
	ui!(ui, host =>
		<div class="da-side-empty">{msg.to_owned()}</div>
	);
}

fn render_list_footer(
	ui: &mut Ui<Tern>,
	host: NodeId,
	shown: usize,
	total: u64,
	load_more: Option<(u64, SideTab, usize)>,
) {
	let foot = ui!(ui, host =>
		<div class="da-side-foot">
			<span>{format!("Showing {shown} of {total}")}</span>
			<span ref=more_slot/>
		</div>
	);
	if total > shown as u64
		&& let Some((id, tab, current_len)) = load_more
	{
		let next_limit = current_len.saturating_add(PAGE_SIZE).min(u32::MAX as usize) as u32;
		let btn = ui!(ui, foot.more_slot =>
			<button class="btn sm quiet" title="Fetch next page">
				{format!("Load more ({shown} / {total})")}
			</button>
		)
		.root;
		ui.on(btn, EventKind::Click, move |app: &mut Tern, _| {
			dispatch_tab_query(app, id, tab, next_limit);
		});
	}
}

fn on_filter_changed(app: &mut Tern, id: u64, q: String) {
	let tab = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.map_or(SideTab::Functions, |b| b.side_tab);
	if let Some(view) = app.stage.disasm_mut(id) {
		view.sidebar.filter = q;
		view.sidebar.selected_idx = 0;
		view.sidebar.filter_seq = view.sidebar.filter_seq.wrapping_add(1);
		view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
	}
	dispatch_tab_query(app, id, tab, PAGE_SIZE as u32);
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
		view.sidebar.selected_idx = 0;
		view.sidebar.filter_seq = view.sidebar.filter_seq.wrapping_add(1);
		view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
	}
	dispatch_tab_query(app, id, tab, PAGE_SIZE as u32);
	app.render();
}

fn step_selection(app: &mut Tern, id: u64, delta: i32) {
	let Some(tab) = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.map(|b| b.side_tab)
	else {
		return;
	};
	let Some(view) = app.stage.disasm_mut(id) else {
		return;
	};
	let len = match tab {
		SideTab::Functions => view.sidebar.functions.len(),
		SideTab::Names => view.names.items.len(),
		SideTab::Strings => view.sidebar.strings.len(),
		SideTab::Types => view.sidebar.types.len(),
		SideTab::Imports => view.sidebar.imports.len(),
		SideTab::Exports => view.sidebar.exports.len(),
		SideTab::Segments => view.sidebar.segments.len(),
		SideTab::Problems => view.problems.items.len(),
		SideTab::Bookmarks | SideTab::Libs => 0,
	};
	if len == 0 {
		return;
	}
	let cur = view.sidebar.selected_idx as i64;
	let next = (cur + i64::from(delta)).clamp(0, (len - 1) as i64) as usize;
	if next != view.sidebar.selected_idx {
		view.sidebar.selected_idx = next;
		view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
		app.render();
	}
}

fn dispatch_tab_query(app: &mut Tern, id: u64, tab: SideTab, limit: u32) {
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
		if tab == SideTab::Names
			&& let Some(view) = app.stage.disasm_mut(id)
			&& let Some(snap) = &view.static_snap
		{
			view.names = static_list_names(snap, 0, limit, filter.as_deref(), sort);
			view.sidebar.rev = view.sidebar.rev.wrapping_add(1);
			app.render();
		}
		return;
	}
	match tab {
		SideTab::Functions => {
			super::submit_op(
				app,
				id,
				DisasmOp::ListFunctions { offset: 0, limit, filter, sort },
				PendingKind::Functions { filter_seq: seq },
			);
		},
		SideTab::Names => {
			super::submit_op(
				app,
				id,
				DisasmOp::ListNames { offset: 0, limit, filter, sort },
				PendingKind::Names { filter_seq: seq },
			);
		},
		SideTab::Strings => {
			super::submit_op(
				app,
				id,
				DisasmOp::ListStrings { offset: 0, limit, filter, sort },
				PendingKind::Strings { filter_seq: seq },
			);
		},
		SideTab::Types => {
			super::submit_op(
				app,
				id,
				DisasmOp::ListTypes { offset: 0, limit, filter },
				PendingKind::Types { filter_seq: seq },
			);
		},
		SideTab::Imports => {
			super::submit_op(
				app,
				id,
				DisasmOp::ListImports { offset: 0, limit, filter },
				PendingKind::Imports { filter_seq: seq },
			);
		},
		SideTab::Exports => {
			super::submit_op(
				app,
				id,
				DisasmOp::ListExports { offset: 0, limit, filter },
				PendingKind::Exports { filter_seq: seq },
			);
		},
		SideTab::Problems => {
			super::submit_op(
				app,
				id,
				DisasmOp::ListProblems { offset: 0, limit },
				PendingKind::Problems,
			);
		},
		SideTab::Libs => {
			super::submit_op(app, id, DisasmOp::ListTypeLibs, PendingKind::TypeLibs);
			super::submit_op(app, id, DisasmOp::ListSignatures, PendingKind::Signatures);
		},
		SideTab::Segments | SideTab::Bookmarks => {},
	}
}

fn jump_selected_match(app: &mut Tern, id: u64) {
	let Some(block) = app.session.pane(id).and_then(Pane::disasm).cloned() else {
		return;
	};
	let target = app.stage.disasm(id).and_then(|view| {
		let q = view.sidebar.filter.trim().to_ascii_lowercase();
		let sel = view.sidebar.selected_idx;
		match block.side_tab {
			SideTab::Functions => {
				let mut it = view.sidebar.functions.iter().filter(|f| {
					q.is_empty()
						|| f.name.to_ascii_lowercase().contains(&q)
						|| f
							.demangled
							.as_deref()
							.is_some_and(|d| d.to_ascii_lowercase().contains(&q))
				});
				it.clone().nth(sel).or_else(|| it.next()).map(|f| f.ea)
			},
			SideTab::Names => {
				let mut it = view.names.items.iter().filter(|n| {
					q.is_empty()
						|| n.name.to_ascii_lowercase().contains(&q)
						|| n
							.demangled
							.as_deref()
							.is_some_and(|d| d.to_ascii_lowercase().contains(&q))
				});
				it.clone().nth(sel).or_else(|| it.next()).map(|n| n.ea)
			},
			SideTab::Strings => {
				let mut it = view
					.sidebar
					.strings
					.iter()
					.filter(|s| q.is_empty() || s.text.to_ascii_lowercase().contains(&q));
				it.clone().nth(sel).or_else(|| it.next()).map(|s| s.ea)
			},
			SideTab::Imports => {
				let mut it = view.sidebar.imports.iter().filter(|i| {
					q.is_empty()
						|| i.name.to_ascii_lowercase().contains(&q)
						|| i.module.to_ascii_lowercase().contains(&q)
				});
				it.clone().nth(sel).or_else(|| it.next()).map(|i| i.ea)
			},
			SideTab::Exports => {
				let mut it = view
					.sidebar
					.exports
					.iter()
					.filter(|e| q.is_empty() || e.name.to_ascii_lowercase().contains(&q));
				it.clone().nth(sel).or_else(|| it.next()).map(|e| e.ea)
			},
			SideTab::Segments => {
				let mut it = view
					.sidebar
					.segments
					.iter()
					.filter(|s| q.is_empty() || s.name.to_ascii_lowercase().contains(&q));
				it.clone()
					.nth(sel)
					.or_else(|| it.next())
					.map(|s| s.start_ea)
			},
			SideTab::Bookmarks => {
				let mut it = block
					.bookmarks
					.iter()
					.filter(|b| q.is_empty() || b.note.to_ascii_lowercase().contains(&q));
				it.clone().nth(sel).or_else(|| it.next()).map(|b| b.ea)
			},
			SideTab::Problems => {
				let mut it = view.problems.items.iter().filter(|p| {
					q.is_empty()
						|| p.kind.to_ascii_lowercase().contains(&q)
						|| p.description.to_ascii_lowercase().contains(&q)
				});
				it.clone().nth(sel).or_else(|| it.next()).map(|p| p.ea)
			},
			SideTab::Types | SideTab::Libs => None,
		}
	});
	if let Some(ea) = target {
		super::jump_to(app, id, ea);
	}
}

fn tab_count(view: &DisasmView, block: &DisasmBlock, tab: SideTab) -> u64 {
	match tab {
		SideTab::Functions => view.meta.counts.functions.max(view.sidebar.functions_total),
		SideTab::Names => {
			let cached = view
				.meta
				.counts
				.names
				.max(view.names.total)
				.max(view.names.items.len() as u64);
			if cached > 0 {
				cached
			} else {
				view
					.static_snap
					.as_ref()
					.map_or(0, |s| (s.functions.len() + s.exports.len() + s.imports.len()) as u64)
			}
		},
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
		SideTab::Problems => view
			.meta
			.counts
			.problems
			.max(view.problems.total)
			.max(view.problems.items.len() as u64),
		SideTab::Libs => (view.type_libs.len() + view.signatures.len()) as u64,
	}
}

fn short_name_kind(kind: &str) -> &'static str {
	match kind.to_ascii_lowercase().as_str() {
		"func" | "function" => "func",
		"data" => "data",
		"import" | "imp" => "imp",
		"export" | "exp" => "exp",
		"label" | "lbl" => "lbl",
		_ => "sym",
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
