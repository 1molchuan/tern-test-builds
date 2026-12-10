//! Left docked Navigator sidebar for `DisasmBlock`.
//!
//! Follows Tern's Files pane and Git Ref Digest design grammar: a clean 32px
//! section picker header (`.da-side-head`) opening the 10-section menu
//! (`Functions · Names · Strings · Types · Imports · Exports · Segments ·
//! Bookmarks · Problems · Libraries`), a flat hairline filter row
//! (`.da-side-filter-row`), 24px single-line dense rows (`.da-row.da-srow`),
//! a collapsible 40px icon rail (`.da-side-rail`), live server-side or static
//! filtering, multi-key sorting, Load More pagination, keyboard navigation,
//! an inline Type Layout Inspector + C Declaration editor, Type Library /
//! FLIRT Signature controls, and persistent address bookmarks.

use std::fmt::Write as _;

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
			<div ref=rail class="da-side-rail" role="tablist" aria-label="Navigator sections"/>
			<div ref=expanded class="da-side-expanded">
				<div ref=head class="da-side-head"/>
				<div class="da-side-filter-row">
					<i:search/>
					<input ref=filter_input class="da-side-filter" autocomplete="off" spellcheck="false"
						placeholder="Filter…" aria-label="Filter navigator"/>
				</div>
				<div ref=list_host class="da-side-list"/>
				<div ref=type_detail_host class="da-type-detail"/>
			</div>
		</aside>
	);

	// 40px collapsed icon rail: 1 button per SideTab in canonical SideTab::ALL
	// order.
	for tab in SideTab::ALL {
		let btn = mount_rail_button(ui, r.rail, tab);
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

	state.root = Some(r.root);
	state.tabs_row = Some(r.head);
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
	let (Some(root), Some(head), Some(list_host), Some(type_detail_host)) = (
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
			view.meta.counts.segments,
			view.meta.counts.problems,
			view.sidebar.sort as u8,
		),
		(
			view.sidebar.functions.len(),
			view.sidebar.strings.len(),
			view.sidebar.types.len(),
			view.sidebar.imports.len(),
			view.sidebar.exports.len(),
			view.sidebar.segments.len(),
			view.sidebar.selected_type.is_some(),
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

	// Toggle collapsed icon rail vs expanded content.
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
			ui.set_attr(btn, "title", format!("{} ({count})", tab_title(tab)));
		}
	}

	if block.side_collapsed || block.side_hidden {
		return;
	}

	// Render 32px section picker header (active section dropdown + quiet
	// actions).
	render_header(ui, head, view, block, id);

	// Render active section's 24px single-line rows.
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

fn mount_tab_icon(ui: &mut Ui<Tern>, slot: NodeId, tab: SideTab) {
	match tab {
		SideTab::Functions => {
			ui!(ui, slot => <i:code/>);
		},
		SideTab::Names => {
			ui!(ui, slot => <i:tag/>);
		},
		SideTab::Strings => {
			ui!(ui, slot => <i:text-quote/>);
		},
		SideTab::Types => {
			ui!(ui, slot => <i:box/>);
		},
		SideTab::Imports => {
			ui!(ui, slot => <i:log-in/>);
		},
		SideTab::Exports => {
			ui!(ui, slot => <i:log-out/>);
		},
		SideTab::Segments => {
			ui!(ui, slot => <i:layers/>);
		},
		SideTab::Bookmarks => {
			ui!(ui, slot => <i:star/>);
		},
		SideTab::Problems => {
			ui!(ui, slot => <i:warn/>);
		},
		SideTab::Libs => {
			ui!(ui, slot => <i:database/>);
		},
	}
}

fn mount_rail_button(ui: &mut Ui<Tern>, rail: NodeId, tab: SideTab) -> NodeId {
	let tip = tab_title(tab);
	let btn = ui!(ui, rail =>
		<button class="da-rail-btn" title={tip} aria-label={tip}/>
	)
	.root;
	mount_tab_icon(ui, btn, tab);
	btn
}

fn render_header(ui: &mut Ui<Tern>, head: NodeId, view: &DisasmView, block: &DisasmBlock, id: u64) {
	ui.clear_children(head);

	let tab = block.side_tab;
	let count = tab_count(view, block, tab);
	let picker_tip = format!("Switch navigator section ({} · {count})", tab_title(tab));
	let sort_tip = format!("Sort: {}", sort_tooltip_label(view.sidebar.sort));

	let p = ui!(ui, head =>
		<button ref=picker class="da-side-picker" aria-haspopup="menu" title={picker_tip}>
			<span ref=ico class="da-side-picker-ico" aria-hidden="true"/>
			<span class="da-side-picker-lbl">{tab_title(tab)}</span>
			<span class="da-side-picker-cnt">{format_compact_count(count)}</span>
			<span class="da-side-picker-chev" aria-hidden="true"><i:chev/></span>
		</button>
	);
	let h = ui!(ui, head =>
		<div ref=acts class="da-side-acts">
			<span ref=extra_slot class="da-side-extra"/>
			<button ref=sort_btn class="da-ic-btn" title={sort_tip.clone()} aria-label={sort_tip}>
				<i:list-ordered/>
			</button>
			<button ref=collapse_btn class="da-ic-btn"
				title="Cycle sidebar: Full / Rail / Hidden ([)"
				aria-label="Cycle sidebar visibility">
				<i:sidebar/>
			</button>
		</div>
	);

	mount_tab_icon(ui, p.ico, tab);

	// Section picker menu anchored directly below the button's bottom-left.
	let picker_btn = p.picker;
	ui.on(picker_btn, EventKind::PointerDown, move |app: &mut Tern, ev| {
		if ev.button != PointerButton::Primary {
			return;
		}
		ev.stop();
		ev.prevent();
		let rect = app.ui.rect(picker_btn);
		super::menus::open_sidebar_tabs_menu(app, id, rect.x, rect.y + rect.h);
	});

	// Optional contextual action button (+ on Types/Bookmarks, Refresh on Libs).
	match tab {
		SideTab::Types => {
			let add_btn = ui!(ui, h.extra_slot =>
				<button class="da-ic-btn" title="New local type…" aria-label="New local type">
					<i:plus/>
				</button>
			)
			.root;
			ui.on(add_btn, EventKind::Click, move |app: &mut Tern, _| {
				super::open_modal(app, id, ActiveModal::SetType {
					target:        String::new(),
					is_local_type: true,
					value:         String::from("struct NewStruct {\n\tuint64_t field0;\n};"),
				});
			});
		},
		SideTab::Bookmarks => {
			let add_btn = ui!(ui, h.extra_slot =>
				<button class="da-ic-btn"
					title="Add or edit bookmark at current address (Alt+M)"
					aria-label="Add bookmark">
					<i:plus/>
				</button>
			)
			.root;
			ui.on(add_btn, EventKind::Click, move |app: &mut Tern, _| {
				let cur_ea = app.stage.disasm(id).map_or(0, |v| v.cursor_ea);
				let cur_note = app
					.session
					.pane(id)
					.and_then(Pane::disasm)
					.and_then(|b| b.bookmarks.iter().find(|bm| bm.ea == cur_ea))
					.map(|bm| bm.note.clone())
					.or_else(|| app.stage.disasm(id).and_then(|v| v.symbol_at(cur_ea)))
					.unwrap_or_default();
				super::open_modal(app, id, ActiveModal::BookmarkNote { ea: cur_ea, note: cur_note });
			});
		},
		SideTab::Libs => {
			let refresh_btn = ui!(ui, h.extra_slot =>
				<button class="da-ic-btn"
					title="Refresh type libraries & signatures"
					aria-label="Refresh type libraries and signatures">
					<i:refresh/>
				</button>
			)
			.root;
			ui.on(refresh_btn, EventKind::Click, move |app: &mut Tern, _| {
				super::submit_op(app, id, DisasmOp::ListTypeLibs, PendingKind::TypeLibs);
				super::submit_op(app, id, DisasmOp::ListSignatures, PendingKind::Signatures);
			});
		},
		_ => {},
	}

	// Cycle sort mode (Address -> Name -> Size -> Xrefs).
	ui.on(h.sort_btn, EventKind::Click, move |app: &mut Tern, _| {
		cycle_sort(app, id);
	});

	// Cycle sidebar mode (Full -> Rail -> Hidden -> Full).
	ui.on(h.collapse_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::cycle_sidebar(app, id);
	});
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
		let is_lib = f.flags.iter().any(|fl| fl == "lib");
		let is_thunk = f.flags.iter().any(|fl| fl == "thunk");
		let is_noreturn = f.flags.iter().any(|fl| fl == "noreturn");

		let mut tip = format!("{display} · {ea_str} · {size_str}");
		if f.xrefs > 0 {
			let _ = write!(tip, " · {} xrefs", f.xrefs);
		}
		if !f.flags.is_empty() {
			let _ = write!(tip, " · {}", f.flags.join(", "));
		}

		let row = ui!(ui, host =>
			<div class="da-row da-srow" class:on={is_cur} title={tip}>
				<span class="da-srow-ico" aria-hidden="true">
					<span class="da-srow-dot" class:is-lib={is_lib} class:is-thunk={is_thunk}
						class:is-noreturn={is_noreturn}/>
				</span>
				<span class="da-srow-lbl">{display.to_owned()}</span>
				<span class="da-srow-meta">{size_str}</span>
			</div>
		)
		.root;

		let ea = f.ea;
		let menu_name = f.name.clone();
		ui.on(row, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, ea);
		});
		ui.on(row, EventKind::PointerDown, move |app: &mut Tern, ev| {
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
		None,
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
		let display = if block.demangle {
			n.demangled
				.as_deref()
				.filter(|d| !d.is_empty())
				.unwrap_or(&n.name)
		} else {
			n.name.as_str()
		};
		let ea_str = view.fmt_ea(n.ea);
		let mut tip = if display != n.name {
			format!("{display} ({}) · {ea_str}", n.name)
		} else {
			format!("{display} · {ea_str}")
		};
		if !n.seg.is_empty() {
			let _ = write!(tip, " · {}", n.seg);
		}
		if !n.kind.is_empty() {
			let _ = write!(tip, " · {}", n.kind);
		}

		let r = ui!(ui, host =>
			<div class="da-row da-srow" class:on={is_cur} title={tip}>
				<span ref=ico class="da-srow-ico" aria-hidden="true"/>
				<span class="da-srow-lbl">{display.to_owned()}</span>
				<span class="da-srow-meta">{ea_str}</span>
			</div>
		);
		mount_name_kind_icon(ui, r.ico, &n.kind);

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
			super::menus::name_row(app, id, ev.x, ev.y, ea, menu_name.clone());
		});
	}

	render_list_footer(
		ui,
		host,
		shown,
		total,
		(!client_filter).then_some((id, SideTab::Names, loaded_len)),
		None,
	);
}

fn mount_name_kind_icon(ui: &mut Ui<Tern>, slot: NodeId, kind: &str) {
	match kind.to_ascii_lowercase().as_str() {
		"func" | "function" => {
			ui!(ui, slot => <i:code/>);
		},
		"data" => {
			ui!(ui, slot => <i:binary/>);
		},
		"import" | "imp" => {
			ui!(ui, slot => <i:log-in/>);
		},
		"export" | "exp" => {
			ui!(ui, slot => <i:log-out/>);
		},
		"label" | "lbl" => {
			ui!(ui, slot => <i:hash/>);
		},
		_ => {
			ui!(ui, slot => <i:tag/>);
		},
	}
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
		let meta_str = if s.len > 0 {
			format_bytes(u64::from(s.len))
		} else {
			ea_str.clone()
		};
		let enc = if s.encoding.is_empty() {
			"ascii"
		} else {
			s.encoding.as_str()
		};
		let mut tip = format!("{} · {ea_str} · {enc}", s.text);
		if s.len > 0 {
			let _ = write!(tip, " · {}", format_bytes(u64::from(s.len)));
		}
		if s.xrefs > 0 {
			let _ = write!(tip, " · {} xrefs", s.xrefs);
		}

		let row = ui!(ui, host =>
			<div class="da-row da-srow" class:on={is_cur} title={tip}>
				<span class="da-srow-ico" aria-hidden="true"><i:text-quote/></span>
				<span class="da-srow-lbl da-srow-str">{preview}</span>
				<span class="da-srow-meta">{meta_str}</span>
			</div>
		)
		.root;

		let ea = s.ea;
		let menu_text = s.text.clone();
		ui.on(row, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, ea);
		});
		ui.on(row, EventKind::PointerDown, move |app: &mut Tern, ev| {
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
		None,
	);
}

fn render_types(ui: &mut Ui<Tern>, host: NodeId, view: &DisasmView, id: u64) {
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

	for (idx, t) in rows.into_iter().enumerate() {
		let is_on = active_name == Some(t.name.as_str())
			|| (!q.is_empty() && idx == view.sidebar.selected_idx);
		let kind_glyph = type_kind_glyph(t.kind);
		let size_str = format_bytes(t.size);
		let mut tip = format!("{} {} · {size_str}", type_kind_label(t.kind), t.name);
		if t.member_count > 0 {
			let _ = write!(tip, " · {} fields", t.member_count);
		}
		if t.align > 0 {
			let _ = write!(tip, " · align {}", t.align);
		}

		let row = ui!(ui, host =>
			<div class="da-row da-srow" class:on={is_on} title={tip}>
				<span class="da-srow-ico da-srow-kind"
					class:is-struct={t.kind == TypeKind::Struct}
					class:is-union={t.kind == TypeKind::Union}
					class:is-enum={t.kind == TypeKind::Enum}
					class:is-typedef={t.kind == TypeKind::Typedef}
					aria-hidden="true">
					{kind_glyph}
				</span>
				<span class="da-srow-lbl">{t.name.clone()}</span>
				<span class="da-srow-meta">{size_str}</span>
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
		None,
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
				<button ref=edit_btn class="btn sm quiet" title="Edit C declaration">{"Edit"}</button>
				<button ref=close_btn class="da-ic-btn" title="Close type layout" aria-label="Close type layout">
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
		let ea_str = view.fmt_ea(imp.ea);
		let meta_str = if imp.module.is_empty() {
			ea_str.clone()
		} else {
			imp.module.clone()
		};
		let mut tip = if imp.module.is_empty() {
			format!("{} · {ea_str}", imp.name)
		} else {
			format!("{}!{} · {ea_str}", imp.module, imp.name)
		};
		if imp.xrefs > 0 {
			let _ = write!(tip, " · {} xrefs", imp.xrefs);
		}

		let row = ui!(ui, host =>
			<div class="da-row da-srow" class:on={is_cur} title={tip}>
				<span class="da-srow-ico" aria-hidden="true"><i:log-in/></span>
				<span class="da-srow-lbl">{imp.name.clone()}</span>
				<span class="da-srow-meta">{meta_str}</span>
			</div>
		)
		.root;

		let ea = imp.ea;
		let menu_name = imp.name.clone();
		ui.on(row, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, ea);
		});
		ui.on(row, EventKind::PointerDown, move |app: &mut Tern, ev| {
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
		None,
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
		let mut tip = format!("{} · {ea_str}", exp.name);
		if let Some(ord) = exp.ordinal {
			let _ = write!(tip, " · #{ord}");
		}
		if let Some(fwd) = &exp.forwarder {
			let _ = write!(tip, " → {fwd}");
		}

		let row = ui!(ui, host =>
			<div class="da-row da-srow" class:on={is_cur} title={tip}>
				<span class="da-srow-ico" aria-hidden="true"><i:log-out/></span>
				<span class="da-srow-lbl">{exp.name.clone()}</span>
				<span class="da-srow-meta">{ea_str}</span>
			</div>
		)
		.root;

		let ea = exp.ea;
		let menu_name = exp.name.clone();
		ui.on(row, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, ea);
		});
		ui.on(row, EventKind::PointerDown, move |app: &mut Tern, ev| {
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
		None,
	);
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
	let shown = rows.len();

	if shown == 0 {
		render_empty_list(ui, host, "No matching segments.");
	} else {
		for (idx, seg) in rows.into_iter().enumerate() {
			let is_cur = (view.cursor_ea >= seg.start_ea && view.cursor_ea < seg.end_ea)
				|| (!q.is_empty() && idx == view.sidebar.selected_idx);
			let range = format!("{}..{}", view.fmt_ea(seg.start_ea), view.fmt_ea(seg.end_ea));
			let perm = if seg.perm.is_empty() {
				"---"
			} else {
				seg.perm.as_str()
			};
			let seg_size = seg.end_ea.saturating_sub(seg.start_ea);
			let size_str = format_bytes(seg_size);
			let meta_str = format!("{perm} · {size_str}");
			let is_exec = perm.contains('x');
			let is_write = !is_exec && perm.contains('w');

			let mut tip = format!("{} ({range}) · {perm} · {size_str}", seg.name);
			if !seg.class.is_empty() {
				let _ = write!(tip, " · {}", seg.class);
			}

			let row = ui!(ui, host =>
				<div class="da-row da-srow" class:on={is_cur} title={tip}>
					<span class="da-srow-ico" class:is-exec={is_exec} class:is-write={is_write}
						aria-hidden="true">
						<i:layers/>
					</span>
					<span class="da-srow-lbl">{seg.name.clone()}</span>
					<span class="da-srow-meta">{meta_str}</span>
				</div>
			)
			.root;

			let start = seg.start_ea;
			let seg_name = seg.name.clone();
			ui.on(row, EventKind::Click, move |app: &mut Tern, _| {
				super::jump_to(app, id, start);
			});
			ui.on(row, EventKind::PointerDown, move |app: &mut Tern, ev| {
				if ev.button != PointerButton::Secondary {
					return;
				}
				ev.stop();
				ev.prevent();
				super::menus::segment_row(app, id, ev.x, ev.y, start, seg_name.clone());
			});
		}
	}

	render_list_footer(ui, host, shown, total, None, Some(id));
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
	let shown = rows.len();

	if shown == 0 {
		render_empty_list(
			ui,
			host,
			"No bookmarks yet. Press M or Alt+M to bookmark the current address.",
		);
		return;
	}

	for (idx, bm) in rows.into_iter().enumerate() {
		let ea = bm.ea;
		let ea_str = view.fmt_ea(ea);
		let is_cur = view.cursor_ea == ea || (!q.is_empty() && idx == view.sidebar.selected_idx);
		let label = if !bm.note.is_empty() {
			bm.note.clone()
		} else {
			view.symbol_at(ea).unwrap_or_else(|| ea_str.clone())
		};
		let tip = format!("{label} · {ea_str}");

		let r = ui!(ui, host =>
			<div class="da-row da-srow" class:on={is_cur} title={tip}>
				<span class="da-srow-ico" aria-hidden="true"><i:star/></span>
				<span class="da-srow-lbl">{label}</span>
				<span class="da-srow-acts">
					<button ref=edit class="da-row-del" title="Edit bookmark note" aria-label="Edit bookmark note">
						<i:pen/>
					</button>
					<button ref=del class="da-row-del" title="Remove bookmark" aria-label="Remove bookmark">
						<i:x/>
					</button>
				</span>
				<span class="da-srow-meta">{ea_str}</span>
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

	render_list_footer(ui, host, shown, total, None, None);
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
			"problem"
		} else {
			p.kind.as_str()
		};
		let desc = if p.description.is_empty() {
			kind_lbl
		} else {
			p.description.as_str()
		};
		let ea_str = view.fmt_ea(p.ea);
		let mut tip = format!("[{kind_lbl}] {desc} · {ea_str}");
		if !p.seg.is_empty() {
			let _ = write!(tip, " · {}", p.seg);
		}

		let row = ui!(ui, host =>
			<div class="da-row da-srow" class:on={is_cur} title={tip}>
				<span class="da-srow-ico is-warn" aria-hidden="true"><i:warn/></span>
				<span class="da-srow-lbl">{desc.to_owned()}</span>
				<span class="da-srow-meta">{kind_lbl.to_owned()}</span>
			</div>
		)
		.root;

		let ea = p.ea;
		let menu_kind = p.kind.clone();
		let menu_desc = desc.to_owned();
		ui.on(row, EventKind::Click, move |app: &mut Tern, _| {
			super::jump_to(app, id, ea);
		});
		ui.on(row, EventKind::PointerDown, move |app: &mut Tern, ev| {
			if ev.button != PointerButton::Secondary {
				return;
			}
			ev.stop();
			ev.prevent();
			super::menus::problem_row(app, id, ev.x, ev.y, ea, menu_kind.clone(), menu_desc.clone());
		});
	}

	render_list_footer(
		ui,
		host,
		shown,
		total,
		(!client_filter).then_some((id, SideTab::Problems, loaded_len)),
		None,
	);
}

fn render_libs(ui: &mut Ui<Tern>, host: NodeId, view: &DisasmView, id: u64) {
	let q = view.sidebar.filter.trim().to_ascii_lowercase();

	// Section 1: Type libraries (Shift+F11)
	ui!(ui, host =>
		<div class="da-side-sec">
			<span class="da-side-sec-lbl">{"Type libraries"}</span>
			<span class="da-side-sec-cnt">{format_compact_count(view.type_libs.len() as u64)}</span>
		</div>
	);

	let til_load_row = ui!(ui, host =>
		<div class="da-side-til-row">
			<input ref=til_in class="da-side-filter" autocomplete="off" spellcheck="false"
				placeholder="Load type library (e.g. gnulnx_x64)…" aria-label="Load type library"/>
			<button ref=load_btn class="da-ic-btn" title="Load type library by name" aria-label="Load type library">
				<i:plus/>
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
			let count_lbl = format_compact_count(tl.types_count);
			let meta_lbl = if tl.loaded {
				format!("✓ {count_lbl}")
			} else {
				count_lbl
			};
			let mut tip = if tl.description.is_empty() {
				tl.name.clone()
			} else {
				format!("{} — {}", tl.name, tl.description)
			};
			let _ = write!(tip, " · {} types", tl.types_count);
			if tl.loaded {
				tip.push_str(" · loaded");
			}

			let r = ui!(ui, host =>
				<div class="da-row da-srow" class:on={tl.loaded} title={tip}>
					<span class="da-srow-ico" class:is-loaded={tl.loaded} aria-hidden="true">
						<i:database/>
					</span>
					<span class="da-srow-lbl">{tl.name.clone()}</span>
					<span ref=act_slot class="da-srow-acts"/>
					<span class="da-srow-meta">{meta_lbl}</span>
				</div>
			);

			if !tl.loaded {
				let til_name = tl.name.clone();
				let load_b = ui!(ui, r.act_slot =>
					<button class="da-srow-act" title="Load this type library">{"Load"}</button>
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

			let menu_name = tl.name.clone();
			let is_loaded = tl.loaded;
			ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
				if ev.button != PointerButton::Secondary {
					return;
				}
				ev.stop();
				ev.prevent();
				super::menus::typelib_row(app, id, ev.x, ev.y, menu_name.clone(), false, is_loaded);
			});
		}
	}

	// Section 2: Signatures (Shift+F5)
	ui!(ui, host =>
		<div class="da-side-sec">
			<span class="da-side-sec-lbl">{"Signatures"}</span>
			<span class="da-side-sec-cnt">{format_compact_count(view.signatures.len() as u64)}</span>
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
		render_empty_list(ui, host, "No signatures listed.");
	} else {
		for sig in filtered_sigs {
			let applied = sig.state.eq_ignore_ascii_case("applied");
			let state_lbl = if sig.state.is_empty() {
				"available"
			} else {
				sig.state.as_str()
			};
			let meta_lbl = if applied {
				format!("✓ {}", sig.matches)
			} else {
				sig.matches.to_string()
			};
			let mut tip = if sig.library.is_empty() {
				sig.name.clone()
			} else {
				format!("{} — {}", sig.name, sig.library)
			};
			let _ = write!(tip, " · {state_lbl} · {} matches", sig.matches);

			let r = ui!(ui, host =>
				<div class="da-row da-srow" class:on={applied} title={tip}>
					<span class="da-srow-ico" class:is-loaded={applied} aria-hidden="true">
						<i:shield/>
					</span>
					<span class="da-srow-lbl">{sig.name.clone()}</span>
					<span ref=act_slot class="da-srow-acts"/>
					<span class="da-srow-meta">{meta_lbl}</span>
				</div>
			);

			let sig_name = sig.name.clone();
			let apply_b = ui!(ui, r.act_slot =>
				<button class="da-srow-act" title="Apply FLIRT signature">{"Apply"}</button>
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

			let menu_name = sig.name.clone();
			ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev| {
				if ev.button != PointerButton::Secondary {
					return;
				}
				ev.stop();
				ev.prevent();
				super::menus::typelib_row(app, id, ev.x, ev.y, menu_name.clone(), true, applied);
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
	rebase_id: Option<u64>,
) {
	let foot = ui!(ui, host =>
		<div class="da-side-foot">
			<span>{format!("{shown} of {total}")}</span>
			<span ref=more_slot class="da-side-foot-acts"/>
		</div>
	);
	if total > shown as u64
		&& let Some((id, tab, current_len)) = load_more
	{
		let next_limit = current_len.saturating_add(PAGE_SIZE).min(u32::MAX as usize) as u32;
		let btn = ui!(ui, foot.more_slot =>
			<button class="btn sm quiet" title="Fetch next page">
				{"Load more"}
			</button>
		)
		.root;
		ui.on(btn, EventKind::Click, move |app: &mut Tern, _| {
			dispatch_tab_query(app, id, tab, next_limit);
		});
	}
	if let Some(id) = rebase_id {
		let btn = ui!(ui, foot.more_slot =>
			<button class="btn sm quiet" title="Rebase loaded program by signed delta">
				{"Rebase…"}
			</button>
		)
		.root;
		ui.on(btn, EventKind::Click, move |app: &mut Tern, _| {
			super::open_modal(app, id, ActiveModal::RebaseProgram { delta_hex: String::from("0x0") });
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
	let Some((tab, bookmark_len)) = app
		.session
		.pane(id)
		.and_then(Pane::disasm)
		.map(|b| (b.side_tab, b.bookmarks.len()))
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
		SideTab::Bookmarks => bookmark_len,
		SideTab::Problems => view.problems.items.len(),
		SideTab::Libs => 0,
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
	if block.side_tab == SideTab::Types {
		let type_name = app.stage.disasm(id).and_then(|view| {
			let q = view.sidebar.filter.trim().to_ascii_lowercase();
			let sel = view.sidebar.selected_idx;
			let mut it = view
				.sidebar
				.types
				.iter()
				.filter(|t| q.is_empty() || t.name.to_ascii_lowercase().contains(&q));
			it.clone()
				.nth(sel)
				.or_else(|| it.next())
				.map(|t| t.name.clone())
		});
		if let Some(name) = type_name {
			super::request_type_detail(app, id, name);
		}
		return;
	}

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

const fn tab_title(tab: SideTab) -> &'static str {
	match tab {
		SideTab::Functions => "Functions",
		SideTab::Names => "Names",
		SideTab::Strings => "Strings",
		SideTab::Types => "Types",
		SideTab::Imports => "Imports",
		SideTab::Exports => "Exports",
		SideTab::Segments => "Segments",
		SideTab::Bookmarks => "Bookmarks",
		SideTab::Problems => "Problems",
		SideTab::Libs => "Libraries",
	}
}

const fn sort_tooltip_label(sort: ListSort) -> &'static str {
	match sort {
		ListSort::Address => "Address",
		ListSort::Name => "Name",
		ListSort::SizeDesc => "Size",
		ListSort::XrefsDesc => "Xrefs",
	}
}

const fn type_kind_glyph(kind: TypeKind) -> &'static str {
	match kind {
		TypeKind::Struct => "S",
		TypeKind::Union => "U",
		TypeKind::Enum => "E",
		TypeKind::Typedef => "T",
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
	if bytes >= 10 * 1024 * 1024 {
		format!("{}M", bytes / (1024 * 1024))
	} else if bytes >= 1024 * 1024 {
		format!("{:.1}M", bytes as f64 / (1024.0 * 1024.0))
	} else if bytes >= 10 * 1024 {
		format!("{}K", bytes / 1024)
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
				let _ = write!(out, "\\x{:02x}", c as u32);
			},
			c => out.push(c),
		}
		count += 1;
	}
	out.push('"');
	out
}
