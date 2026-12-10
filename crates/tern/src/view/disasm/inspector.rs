//! Right docked EA Inspector Sheet for `DisasmBlock`.
//!
//! Displays contextual information for `view.cursor_ea`:
//! 1. Address Summary (EA, File Offset, Segment, Symbol/Demangled, Function,
//!    quick actions)
//! 2. Applied C Type & Regular / Repeatable Comments
//! 3. Stack Frame & Local Variables (with quick rename)
//! 4. Cross-References (Incoming `To` & Outgoing `From`, clickable to jump)
//! 5. Live Data Interpreter (`u8`..`u64`, `i8`..`i64`, `f32`, `f64`, UTF-8 in
//!    LE & BE)

use stencil_disasm::{EaInfo, XrefEntry};
use stencil_tern_icons::Icon;
use stencil_ui::{EventKind, NodeId, Ui, ui};

use super::{ActiveModal, DisasmView, InspectorState};
use crate::{session::disasm::DisasmBlock, view::Tern};

/// Maximum incoming/outgoing cross-references shown inline before linking to
/// the full `X` picker.
const MAX_INLINE_XREFS: usize = 12;

/// Mounts the right inspector sheet inside `parent` and records DOM handles on
/// `state`.
pub fn mount(ui: &mut Ui<Tern>, parent: NodeId, id: u64, state: &mut InspectorState) {
	let r = ui!(ui, parent =>
		<aside class="da-sheet" aria-label="Address Inspector">
			<header class="da-sheet-head">
				<span class="da-sheet-title">{"Inspector"}</span>
				<span class="da-sheet-ea da-mono">{"—"}</span>
				<button ref=close_btn class="btn sm quiet da-sheet-close" title="Close Inspector (])"
					aria-label="Close Inspector">
					<i:x/>
				</button>
			</header>
			<div ref=body class="da-sheet-body"/>
		</aside>
	);

	ui.on(r.close_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::toggle_inspector(app, id);
	});

	state.root = Some(r.root);
	state.body = Some(r.body);
	state.rev = 1;
}

/// Synchronizes the Inspector Sheet against `view` and `block`.
pub fn sync(ui: &mut Ui<Tern>, view: &mut DisasmView, block: &DisasmBlock) {
	if !block.inspector_open {
		return;
	}
	let (Some(root), Some(body)) = (view.inspector.root, view.inspector.body) else {
		return;
	};

	let sig = stencil_hash::hash((
		view.inspector.rev,
		view.cursor_ea,
		view.current_func_ea,
		view.pseudo.rev,
		view.hex.rev,
		block.demangle,
		block.bookmarks.len(),
		&view.meta.endian,
	));
	if sig == view.inspector.rendered_rev {
		return;
	}
	view.inspector.rendered_rev = sig;

	let ea = view.cursor_ea;
	let ea_str = view.fmt_ea(ea);

	// Update header EA pill (header is child 0 of root, EA span is child 1 of
	// header).
	let root_children = ui.children(root).to_vec();
	if let Some(&head) = root_children.first() {
		let head_children = ui.children(head).to_vec();
		if head_children.len() >= 2 {
			ui.set_text(head_children[1], &ea_str);
		}
	}

	ui.clear_children(body);

	let id = view.id;
	let matching_info = view.inspector.ea_info.as_ref().filter(|i| i.ea == ea);

	render_address_summary(ui, body, view, block, matching_info, ea, id);
	render_type_and_comments(ui, body, view, matching_info, ea, id);
	render_stack_and_lvars(ui, body, view, id);
	render_xrefs(ui, body, view, ea, id);
	render_data_interpreter(ui, body, view, matching_info, ea);
}

fn render_address_summary(
	ui: &mut Ui<Tern>,
	body: NodeId,
	view: &DisasmView,
	block: &DisasmBlock,
	info: Option<&EaInfo>,
	ea: u64,
	id: u64,
) {
	let seg = view
		.sidebar
		.segments
		.iter()
		.find(|s| ea >= s.start_ea && ea < s.end_ea);

	let file_off = info.and_then(|i| i.file_offset).or_else(|| {
		seg.and_then(|s| {
			s.file_offset
				.map(|fo| fo.saturating_add(ea.saturating_sub(s.start_ea)))
		})
	});
	let file_off_str = file_off.map_or_else(|| String::from("—"), |o| format!("0x{o:x}"));

	let seg_name = info
		.map(|i| i.seg.as_str())
		.filter(|s| !s.is_empty())
		.or_else(|| seg.map(|s| s.name.as_str()))
		.unwrap_or("—");
	let seg_perm = seg.map(|s| s.perm.as_str()).filter(|p| !p.is_empty());

	let fallback_sym = view
		.sidebar
		.functions
		.iter()
		.find(|f| f.ea == ea)
		.map(|f| (f.name.as_str(), f.demangled.as_deref()))
		.or_else(|| {
			view
				.sidebar
				.exports
				.iter()
				.find(|e| e.ea == ea)
				.map(|e| (e.name.as_str(), None))
		})
		.or_else(|| {
			view
				.sidebar
				.imports
				.iter()
				.find(|i| i.ea == ea)
				.map(|i| (i.name.as_str(), None))
		});

	let sym_name = info
		.and_then(|i| i.name.as_deref())
		.or_else(|| fallback_sym.map(|(n, _)| n));
	let demangled = info
		.and_then(|i| i.demangled.as_deref())
		.or_else(|| fallback_sym.and_then(|(_, d)| d))
		.filter(|d| Some(*d) != sym_name);

	let func_ea = info.and_then(|i| i.func_ea).or(view.current_func_ea);
	let func_name = info.and_then(|i| i.func_name.as_deref()).or_else(|| {
		func_ea.and_then(|fea| {
			view
				.sidebar
				.functions
				.iter()
				.find(|f| f.ea == fea)
				.map(|f| {
					if block.demangle {
						f.demangled.as_deref().unwrap_or(&f.name)
					} else {
						f.name.as_str()
					}
				})
		})
	});

	let is_bookmarked = block.bookmarks.iter().any(|b| b.ea == ea);
	let cur_name_owned = sym_name.unwrap_or("").to_owned();
	let cur_ty_owned = info.and_then(|i| i.ty.clone()).unwrap_or_default();
	let cur_cmt_owned = info.and_then(|i| i.comment.clone()).unwrap_or_default();

	let sec = ui!(ui, body =>
		<section class="da-insp-sec">
			<div class="da-insp-head">{"Address"}</div>
			<div ref=kv class="da-kv">
				<div class="da-kv-row">
					<span class="da-kv-k">{"EA"}</span>
					<span class="da-kv-v da-mono da-sel">{view.fmt_ea(ea)}</span>
				</div>
				<div class="da-kv-row">
					<span class="da-kv-k">{"File Offset"}</span>
					<span class="da-kv-v da-mono da-sel">{file_off_str}</span>
				</div>
				<div class="da-kv-row">
					<span class="da-kv-k">{"Segment"}</span>
					<span ref=seg_val class="da-kv-v">{seg_name.to_owned()}</span>
				</div>
			</div>
			<div class="da-insp-actions">
				<button ref=rename_btn class="btn sm quiet" title="Rename symbol (N)">{"Rename (N)"}</button>
				<button ref=type_btn class="btn sm quiet" title="Set C type or prototype (Y)">{"Type (Y)"}</button>
				<button ref=cmt_btn class="btn sm quiet" title="Edit comment (;)">{"Comment (;)"}</button>
				<button ref=bm_btn class="btn sm" class:tint={is_bookmarked} class:quiet={!is_bookmarked}
					title="Toggle bookmark (M)">{"Bookmark (M)"}</button>
				<button ref=xref_btn class="btn sm quiet" title="Open Cross-References (X)">{"Xrefs (X)"}</button>
			</div>
		</section>
	);

	if let Some(perm) = seg_perm {
		ui!(ui, sec.seg_val => <span class="da-chip">{perm.to_owned()}</span>);
	}

	if let Some(sym) = sym_name {
		ui!(ui, sec.kv =>
			<div class="da-kv-row">
				<span class="da-kv-k">{"Symbol"}</span>
				<span class="da-kv-v da-mono da-sel" title={sym.to_owned()}>{sym.to_owned()}</span>
			</div>
		);
	}
	if let Some(dem) = demangled {
		ui!(ui, sec.kv =>
			<div class="da-kv-row">
				<span class="da-kv-k">{"Demangled"}</span>
				<span class="da-kv-v da-sel" title={dem.to_owned()}>{dem.to_owned()}</span>
			</div>
		);
	}
	if let Some(fname) = func_name {
		let row = ui!(ui, sec.kv =>
			<div class="da-kv-row">
				<span class="da-kv-k">{"Function"}</span>
				<span ref=fval class="da-kv-v da-link" title={fname.to_owned()}>{fname.to_owned()}</span>
			</div>
		);
		if let Some(fea) = func_ea {
			ui.on(row.fval, EventKind::Click, move |app: &mut Tern, _| {
				super::jump_to(app, id, fea);
			});
		}
	}

	let rename_old = cur_name_owned;
	ui.on(sec.rename_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::open_modal(app, id, ActiveModal::Rename {
			target:    format!("0x{ea:x}"),
			lvar_func: None,
			old_name:  rename_old.clone(),
			value:     rename_old.clone(),
		});
	});
	ui.on(sec.type_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::open_modal(app, id, ActiveModal::SetType {
			target:        format!("0x{ea:x}"),
			is_local_type: false,
			value:         cur_ty_owned.clone(),
		});
	});
	ui.on(sec.cmt_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::open_modal(app, id, ActiveModal::Comment {
			ea,
			repeatable: false,
			kind: None,
			value: cur_cmt_owned.clone(),
		});
	});
	ui.on(sec.bm_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::toggle_bookmark(app, id, ea);
	});
	ui.on(sec.xref_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::open_xrefs_modal(app, id, ea, false);
	});
}

fn render_type_and_comments(
	ui: &mut Ui<Tern>,
	body: NodeId,
	view: &DisasmView,
	info: Option<&EaInfo>,
	ea: u64,
	id: u64,
) {
	let ty_text = info.and_then(|i| i.ty.as_deref()).or_else(|| {
		view
			.pseudo
			.func
			.as_ref()
			.filter(|f| f.func_ea == ea && !f.signature.is_empty())
			.map(|f| f.signature.as_str())
	});
	let reg_cmt = info
		.and_then(|i| i.comment.as_deref())
		.filter(|s| !s.is_empty());
	let rpt_cmt = info
		.and_then(|i| i.rpt_comment.as_deref())
		.filter(|s| !s.is_empty());

	let sec = ui!(ui, body =>
		<section class="da-insp-sec">
			<div class="da-insp-head">{"Type & Comments"}</div>
			<div ref=content class="da-insp-stack"/>
		</section>
	);

	if let Some(ty) = ty_text {
		let ty_owned = ty.to_owned();
		let r = ui!(ui, sec.content =>
			<div class="da-insp-block">
				<div class="da-insp-sub">{"Prototype / Type"}</div>
				<pre ref=code class="da-insp-code da-mono da-sel">{ty.to_owned()}</pre>
			</div>
		);
		ui.on(r.code, EventKind::DblClick, move |app: &mut Tern, _| {
			super::open_modal(app, id, ActiveModal::SetType {
				target:        format!("0x{ea:x}"),
				is_local_type: false,
				value:         ty_owned.clone(),
			});
		});
	} else {
		ui!(ui, sec.content =>
			<div class="da-insp-muted">{"No type applied (press Y to set)."}</div>
		);
	}

	if let Some(cmt) = reg_cmt {
		let cmt_owned = cmt.to_owned();
		let r = ui!(ui, sec.content =>
			<div class="da-insp-block">
				<div class="da-insp-sub">{"Comment"}</div>
				<div ref=val class="da-insp-cmt da-sel">{cmt.to_owned()}</div>
			</div>
		);
		ui.on(r.val, EventKind::DblClick, move |app: &mut Tern, _| {
			super::open_modal(app, id, ActiveModal::Comment {
				ea,
				repeatable: false,
				kind: None,
				value: cmt_owned.clone(),
			});
		});
	}

	if let Some(rpt) = rpt_cmt {
		let rpt_owned = rpt.to_owned();
		let r = ui!(ui, sec.content =>
			<div class="da-insp-block">
				<div class="da-insp-sub">{"Repeatable comment"}</div>
				<div ref=val class="da-insp-cmt da-sel">{rpt.to_owned()}</div>
			</div>
		);
		ui.on(r.val, EventKind::DblClick, move |app: &mut Tern, _| {
			super::open_modal(app, id, ActiveModal::Comment {
				ea,
				repeatable: true,
				kind: Some(String::from("repeatable")),
				value: rpt_owned.clone(),
			});
		});
	}
}

fn render_stack_and_lvars(ui: &mut Ui<Tern>, body: NodeId, view: &DisasmView, id: u64) {
	let Some(func) = view.pseudo.func.as_ref().filter(|f| !f.lvars.is_empty()) else {
		return;
	};
	let func_ea = func.func_ea;

	let sec = ui!(ui, body =>
		<section class="da-insp-sec">
			<div class="da-insp-head">
				<span>{"Stack Frame & Locals"}</span>
				<span class="da-insp-cnt">{func.lvars.len().to_string()}</span>
			</div>
			<div ref=list class="da-lvar-list"/>
		</section>
	);

	for var in &func.lvars {
		let role = if var.is_arg { "arg" } else { "var" };
		let loc = if !var.location.is_empty() {
			var.location.clone()
		} else if let Some(off) = var.stack_off {
			if off < 0 {
				format!("-0x{:x}", off.unsigned_abs())
			} else {
				format!("+0x{off:x}")
			}
		} else {
			String::from("—")
		};
		let row = ui!(ui, sec.list =>
			<div class="da-lvar-row" title={format!("{} {} @ {loc}", var.ty, var.name)}>
				<span class="da-chip" class:da-lvar-arg={var.is_arg}>{role}</span>
				<span class="da-lvar-name da-mono">{var.name.clone()}</span>
				<span class="da-lvar-ty da-mono">{var.ty.clone()}</span>
				<span class="da-lvar-loc da-mono">{loc}</span>
				<button ref=ren class="da-lvar-ren" title="Rename variable (N)" aria-label="Rename variable">
					<i:pen/>
				</button>
			</div>
		);
		let vname = var.name.clone();
		ui.on(row.ren, EventKind::Click, move |app: &mut Tern, ev| {
			ev.stop();
			super::open_modal(app, id, ActiveModal::Rename {
				target:    vname.clone(),
				lvar_func: Some(func_ea),
				old_name:  vname.clone(),
				value:     vname.clone(),
			});
		});
	}
}

fn render_xrefs(ui: &mut Ui<Tern>, body: NodeId, view: &DisasmView, ea: u64, id: u64) {
	let xrefs = view.inspector.xrefs.as_ref().filter(|x| x.ea == ea);
	let to_len = xrefs.map_or(0, |x| x.to.len());
	let from_len = xrefs.map_or(0, |x| x.from.len());

	let sec = ui!(ui, body =>
		<section class="da-insp-sec">
			<div class="da-insp-head">
				<span>{format!("Cross-References ({to_len} to · {from_len} from)")}</span>
				<button ref=all_btn class="btn sm quiet" title="Open full Xrefs picker (X)">{"All"}</button>
			</div>
			<div ref=list class="da-xref-list"/>
		</section>
	);

	ui.on(sec.all_btn, EventKind::Click, move |app: &mut Tern, _| {
		super::open_xrefs_modal(app, id, ea, false);
	});

	let Some(xrefs) = xrefs else {
		ui!(ui, sec.list => <div class="da-insp-muted">{"No cross-references loaded."}</div>);
		return;
	};
	if xrefs.to.is_empty() && xrefs.from.is_empty() {
		ui!(ui, sec.list => <div class="da-insp-muted">{"No cross-references at this address."}</div>);
		return;
	}

	if !xrefs.to.is_empty() {
		ui!(ui, sec.list => <div class="da-insp-sub">{format!("Incoming ({})", xrefs.to.len())}</div>);
		for entry in xrefs.to.iter().take(MAX_INLINE_XREFS) {
			render_xref_row(ui, sec.list, view, entry, id);
		}
		if xrefs.to.len() > MAX_INLINE_XREFS {
			let more = ui!(ui, sec.list =>
				<button class="btn sm quiet da-xref-more">
					{format!("Show all {} incoming…", xrefs.to.len())}
				</button>
			)
			.root;
			ui.on(more, EventKind::Click, move |app: &mut Tern, _| {
				super::open_xrefs_modal(app, id, ea, false);
			});
		}
	}

	if !xrefs.from.is_empty() {
		ui!(ui, sec.list => <div class="da-insp-sub">{format!("Outgoing ({})", xrefs.from.len())}</div>);
		for entry in xrefs.from.iter().take(MAX_INLINE_XREFS) {
			render_xref_row(ui, sec.list, view, entry, id);
		}
		if xrefs.from.len() > MAX_INLINE_XREFS {
			let more = ui!(ui, sec.list =>
				<button class="btn sm quiet da-xref-more">
					{format!("Show all {} outgoing…", xrefs.from.len())}
				</button>
			)
			.root;
			ui.on(more, EventKind::Click, move |app: &mut Tern, _| {
				super::open_xrefs_modal(app, id, ea, true);
			});
		}
	}
}

fn render_xref_row(
	ui: &mut Ui<Tern>,
	parent: NodeId,
	view: &DisasmView,
	entry: &XrefEntry,
	id: u64,
) {
	let kind_str = if entry.kind.is_empty() {
		"ref"
	} else {
		entry.kind.as_str()
	};
	let kind_cls = xref_kind_class(kind_str);
	let ea_str = view.fmt_ea(entry.ea);
	let ctx = entry.func.as_deref().unwrap_or("");
	let preview = if entry.preview.is_empty() {
		ea_str.clone()
	} else {
		entry.preview.clone()
	};
	let tip = if ctx.is_empty() {
		format!("{ea_str}: {preview}")
	} else {
		format!("{ctx} ({ea_str}): {preview}")
	};

	let row = ui!(ui, parent =>
		<div class="da-xref-row" title={tip}>
			<div class="da-xref-top">
				<span class="da-chip" class={kind_cls}>{kind_str.to_owned()}</span>
				<span class="da-xref-ea da-mono">{ea_str}</span>
				<span class="da-xref-fn">{ctx.to_owned()}</span>
			</div>
			<div class="da-xref-prev da-mono">{preview}</div>
		</div>
	)
	.root;

	let target = entry.ea;
	ui.on(row, EventKind::Click, move |app: &mut Tern, _| {
		super::jump_to(app, id, target);
	});
}

fn render_data_interpreter(
	ui: &mut Ui<Tern>,
	body: NodeId,
	view: &DisasmView,
	info: Option<&EaInfo>,
	ea: u64,
) {
	let bytes = resolve_bytes_at(view, info, ea);
	let is_be = view.meta.endian.eq_ignore_ascii_case("big");
	let endian_lbl = if is_be { "Big-Endian" } else { "Little-Endian" };

	let sec = ui!(ui, body =>
		<section class="da-insp-sec">
			<div class="da-insp-head">
				<span>{"Data Interpreter"}</span>
				<span class="da-chip">{endian_lbl}</span>
			</div>
			<div ref=box_node class="da-interp"/>
		</section>
	);

	if bytes.is_empty() {
		ui!(ui, sec.box_node =>
			<div class="da-insp-muted">{"No raw bytes available at this address."}</div>
		);
		return;
	}

	let hex_preview: String = bytes
		.iter()
		.take(16)
		.map(|b| format!("{b:02x}"))
		.collect::<Vec<_>>()
		.join(" ");
	ui!(ui, sec.box_node =>
		<div class="da-interp-hex da-mono da-sel">{hex_preview}</div>
	);

	let tbl = ui!(ui, sec.box_node =>
		<div class="da-interp-tbl">
			<div class="da-interp-row da-interp-hdr">
				<span class="da-interp-ty">{"Type"}</span>
				<span class="da-interp-col" class:is-native={!is_be}>{"LE"}</span>
				<span class="da-interp-col" class:is-native={is_be}>{"BE"}</span>
			</div>
		</div>
	)
	.root;

	// 8-bit values (endian-independent).
	let b0 = bytes[0];
	push_interp_single(ui, tbl, "u8", format!("{b0} (0x{b0:02x})"));
	push_interp_single(ui, tbl, "i8", format!("{}", b0 as i8));

	// 16-bit values.
	if bytes.len() >= 2 {
		let arr: [u8; 2] = [bytes[0], bytes[1]];
		let u16_le = u16::from_le_bytes(arr);
		let u16_be = u16::from_be_bytes(arr);
		push_interp_pair(
			ui,
			tbl,
			"u16",
			format!("{u16_le} (0x{u16_le:04x})"),
			format!("{u16_be} (0x{u16_be:04x})"),
			is_be,
		);
		push_interp_pair(
			ui,
			tbl,
			"i16",
			format!("{}", i16::from_le_bytes(arr)),
			format!("{}", i16::from_be_bytes(arr)),
			is_be,
		);
	}

	// 32-bit integer & float values.
	if bytes.len() >= 4 {
		let arr: [u8; 4] = [bytes[0], bytes[1], bytes[2], bytes[3]];
		let u32_le = u32::from_le_bytes(arr);
		let u32_be = u32::from_be_bytes(arr);
		push_interp_pair(
			ui,
			tbl,
			"u32",
			format!("{u32_le} (0x{u32_le:08x})"),
			format!("{u32_be} (0x{u32_be:08x})"),
			is_be,
		);
		push_interp_pair(
			ui,
			tbl,
			"i32",
			format!("{}", i32::from_le_bytes(arr)),
			format!("{}", i32::from_be_bytes(arr)),
			is_be,
		);
		push_interp_pair(
			ui,
			tbl,
			"f32",
			format_float(f32::from_le_bytes(arr) as f64),
			format_float(f32::from_be_bytes(arr) as f64),
			is_be,
		);
	}

	// 64-bit integer & float values.
	if bytes.len() >= 8 {
		let arr: [u8; 8] =
			[bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]];
		let u64_le = u64::from_le_bytes(arr);
		let u64_be = u64::from_be_bytes(arr);
		push_interp_pair(
			ui,
			tbl,
			"u64",
			format!("{u64_le} (0x{u64_le:x})"),
			format!("{u64_be} (0x{u64_be:x})"),
			is_be,
		);
		push_interp_pair(
			ui,
			tbl,
			"i64",
			format!("{}", i64::from_le_bytes(arr)),
			format!("{}", i64::from_be_bytes(arr)),
			is_be,
		);
		push_interp_pair(
			ui,
			tbl,
			"f64",
			format_float(f64::from_le_bytes(arr)),
			format_float(f64::from_be_bytes(arr)),
			is_be,
		);
	}

	// UTF-8 preview.
	let utf8_preview = decode_utf8_preview(&bytes);
	push_interp_single(ui, tbl, "UTF-8", utf8_preview);
}

fn push_interp_single(ui: &mut Ui<Tern>, tbl: NodeId, ty: &str, val: String) {
	ui!(ui, tbl =>
		<div class="da-interp-row">
			<span class="da-interp-ty">{ty.to_owned()}</span>
			<span class="da-interp-val da-mono da-sel is-native" title={val.clone()}>{val}</span>
		</div>
	);
}

fn push_interp_pair(ui: &mut Ui<Tern>, tbl: NodeId, ty: &str, le: String, be: String, is_be: bool) {
	ui!(ui, tbl =>
		<div class="da-interp-row">
			<span class="da-interp-ty">{ty.to_owned()}</span>
			<span class="da-interp-col da-mono da-sel" class:is-native={!is_be} title={le.clone()}>{le}</span>
			<span class="da-interp-col da-mono da-sel" class:is-native={is_be} title={be.clone()}>{be}</span>
		</div>
	);
}

fn resolve_bytes_at(view: &DisasmView, info: Option<&EaInfo>, ea: u64) -> Vec<u8> {
	if let Some(info) = info
		&& !info.raw_bytes.is_empty()
	{
		return info.raw_bytes.iter().copied().take(16).collect();
	}

	// Fallback 1: synchronized Hex chunk window.
	let chunk = &view.hex.chunk;
	if !chunk.bytes.is_empty() && ea >= chunk.ea {
		let off = (ea - chunk.ea) as usize;
		if off < chunk.bytes.len() {
			let end = (off + 16).min(chunk.bytes.len());
			return chunk.bytes[off..end].to_vec();
		}
	}

	// Fallback 2: Tier-0 raw file bytes mapped via segment file offset or image
	// base.
	if let Some(raw) = &view.raw_bytes {
		let seg_off = view
			.sidebar
			.segments
			.iter()
			.find(|s| ea >= s.start_ea && ea < s.end_ea)
			.and_then(|s| {
				s.file_offset
					.map(|fo| fo.saturating_add(ea.saturating_sub(s.start_ea)))
			})
			.or_else(|| ea.checked_sub(view.meta.base_ea));
		if let Some(off) = seg_off {
			let off = off as usize;
			if off < raw.len() {
				let end = (off + 16).min(raw.len());
				return raw[off..end].to_vec();
			}
		}
	}

	Vec::new()
}

fn decode_utf8_preview(bytes: &[u8]) -> String {
	let slice = &bytes[..bytes.len().min(16)];
	let raw = String::from_utf8_lossy(slice);
	let mut out = String::with_capacity(raw.len() + 2);
	out.push('"');
	for ch in raw.chars() {
		match ch {
			'\0' => out.push_str("\\0"),
			'\n' => out.push_str("\\n"),
			'\r' => out.push_str("\\r"),
			'\t' => out.push_str("\\t"),
			c if c.is_control() => out.push('.'),
			c => out.push(c),
		}
	}
	out.push('"');
	out
}

fn format_float(v: f64) -> String {
	if v.is_nan() {
		String::from("NaN")
	} else if v.is_infinite() {
		if v.is_sign_negative() {
			String::from("-inf")
		} else {
			String::from("+inf")
		}
	} else if v == 0.0 || (v.abs() >= 1e-4 && v.abs() < 1e7) {
		format!("{v:.6}")
	} else {
		format!("{v:.4e}")
	}
}

fn xref_kind_class(kind: &str) -> &'static str {
	match kind.to_ascii_lowercase().as_str() {
		"call" => "da-xref-call",
		"jmp" | "jump" | "branch" => "da-xref-jmp",
		"read" => "da-xref-read",
		"write" => "da-xref-write",
		_ => "da-xref-other",
	}
}
