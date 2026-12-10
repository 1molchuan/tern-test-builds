//! [`FontView`]: the native font inspector (`Mode::Font`).
//!
//! Unpacks and inspects TTF, OTF, TTC, OTC, WOFF 1.0, and WOFF 2.0 files on a
//! background worker (`work::spawn`), then renders:
//! - Hero header with family, subfamily, format badge, and collection face
//!   picker (when the file has more than one face).
//! - Live editable specimen preview drawn directly from `skrifa` vector
//!   outlines onto the GPU (`stencil_gfx::Path`), with selectable sizes and
//!   typographic guide lines.
//! - Live variable-font axis sliders (`wght`, `wdth`, `opsz`, `slnt`, `ital`,
//!   custom axes) that update both the specimen and glyph grid outlines at
//!   interactive frame rates.
//! - Metrics grid and OpenType `name` table metadata.
//! - Filterable, paginated glyph grid rendered from live `skrifa` outlines.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use stencil_code::work;
use stencil_gfx::{FillRule, Paint, Path, Radii, Rect, Size};
use stencil_i18n::tr;
use stencil_icons::Icon;
use stencil_kit::{ContinuousSliderHandle, Select, SelectOption, Slider};
use stencil_math::{Affine2, Vec2};
use stencil_thread::Wake;
use stencil_ui::{
	Component as _, Document, EventKind, NodeId, PaintCx, Painted, Ui, css::Property as P,
	layout::AvailableSpace, ui,
};

use super::{
	FontDocument, FontFaceInfo, SampleLayout, build_glyph_cell_outline, build_sample_layout,
};
use crate::EditorHost;

/// Default pangram shown in the editable specimen field.
const DEFAULT_SAMPLE: &str = "The quick brown fox jumps over the lazy dog 0123456789";
/// Selectable specimen sizes (CSS px).
const SAMPLE_SIZES: &[f32] = &[24.0, 36.0, 48.0, 72.0, 96.0];
/// Default specimen size (CSS px).
const DEFAULT_SIZE: f32 = 48.0;
/// Number of glyph cells rendered per page in the glyph grid.
const GLYPHS_PER_PAGE: usize = 96;

/// Shared interactive state between [`FontView`], its DOM event handlers, and
/// its GPU [`Painted`] canvases.
struct FontState {
	/// Parsed font document once the worker completes.
	doc:           Option<FontDocument>,
	/// Active face index into `doc.faces`.
	face_index:    usize,
	/// Editable sample text shown in the specimen preview.
	sample_text:   String,
	/// Active specimen font size (CSS px).
	sample_size:   f32,
	/// Current variation coordinates `(tag, value)` for the active face.
	variations:    Vec<([u8; 4], f32)>,
	/// Monotonic generation bumped whenever face, text, size, or axes change.
	specimen_gen:  u64,
	/// Monotonic generation bumped whenever face or variation axes change.
	variation_gen: u64,
	/// Current filter string for the glyph grid.
	glyph_query:   String,
	/// Current 0-based page in the filtered glyph grid.
	glyph_page:    usize,
	/// Root container for the active face's sections (rebuilt on face switch).
	face_host:     Option<NodeId>,
	/// Specimen `<input>` node (updated when clicking a glyph cell).
	sample_input:  Option<NodeId>,
	/// Specimen `.ed-font-specimen-canvas` node.
	specimen_node: Option<NodeId>,
	/// Size preset buttons in the specimen toolbar.
	size_buttons:  Vec<(f32, NodeId)>,
	/// Variable-axis slider handles and value labels for Reset.
	axis_controls: Vec<(ContinuousSliderHandle, NodeId, f32)>,
	/// Glyph grid container (`.ed-font-glyphs-grid`).
	glyph_grid:    Option<NodeId>,
	/// Currently mounted `.ed-font-glyph-vec` nodes on the visible page.
	glyph_nodes:   Vec<NodeId>,
	/// Pager label (`"1 / 8"`).
	pager_label:   Option<NodeId>,
	/// Previous page button.
	pager_prev:    Option<NodeId>,
	/// Next page button.
	pager_next:    Option<NodeId>,
}

impl FontState {
	fn new() -> Self {
		Self {
			doc:           None,
			face_index:    0,
			sample_text:   String::from(DEFAULT_SAMPLE),
			sample_size:   DEFAULT_SIZE,
			variations:    Vec::new(),
			specimen_gen:  0,
			variation_gen: 0,
			glyph_query:   String::new(),
			glyph_page:    0,
			face_host:     None,
			sample_input:  None,
			specimen_node: None,
			size_buttons:  Vec::new(),
			axis_controls: Vec::new(),
			glyph_grid:    None,
			glyph_nodes:   Vec::new(),
			pager_label:   None,
			pager_prev:    None,
			pager_next:    None,
		}
	}

	fn active_face(&self) -> Option<&FontFaceInfo> {
		self.doc.as_ref()?.faces.get(self.face_index)
	}

	fn reset_variations_for_active_face(&mut self) {
		self.variations = self
			.active_face()
			.map_or_else(Vec::new, |face| face.axes.iter().map(|a| (a.tag, a.default)).collect());
		self.variation_gen = self.variation_gen.wrapping_add(1);
		self.specimen_gen = self.specimen_gen.wrapping_add(1);
	}

	fn filtered_glyph_indices(&self) -> Vec<usize> {
		let Some(face) = self.active_face() else {
			return Vec::new();
		};
		let query = self.glyph_query.trim();
		if query.is_empty() {
			return (0..face.glyphs.len()).collect();
		}
		let lower = query.to_ascii_lowercase();
		let hex_query = lower
			.strip_prefix("u+")
			.or_else(|| lower.strip_prefix("0x"))
			.and_then(|h| u32::from_str_radix(h, 16).ok());
		let single_char = if query.chars().count() == 1 {
			query.chars().next()
		} else {
			None
		};
		face
			.glyphs
			.iter()
			.enumerate()
			.filter(|(_, g)| {
				if let Some(ch) = single_char
					&& g.codepoint == Some(ch)
				{
					return true;
				}
				if let Some(cp) = hex_query
					&& g.codepoint.is_some_and(|c| u32::from(c) == cp)
				{
					return true;
				}
				if let Some(c) = g.codepoint {
					let u_hex = format!("u+{:04x}", u32::from(c));
					if u_hex.contains(&lower) {
						return true;
					}
				}
				if let Some(name) = &g.name
					&& name.to_ascii_lowercase().contains(&lower)
				{
					return true;
				}
				format!("#{}", g.id).contains(&lower) || g.id.to_string() == lower
			})
			.map(|(i, _)| i)
			.collect()
	}
}

/// Interactive native font inspector view (`Mode::Font`).
pub struct FontView {
	/// `div.ed-font`: scrollable root, focusable.
	root:    NodeId,
	/// `.ed-font-col`: centered content column.
	col:     NodeId,
	/// Bytes currently shown or being parsed.
	bytes:   Option<Arc<[u8]>>,
	/// In-flight background parse task.
	reading: Option<work::Handle<Result<FontDocument, String>>>,
	/// Shared interactive inspector state.
	state:   Rc<RefCell<FontState>>,
}

impl FontView {
	/// Mounts an empty font view of block `id` into `parent`.
	pub fn mount<A: EditorHost>(ui: &mut Ui<A>, parent: NodeId, _id: u64) -> Self {
		let r = ui!(ui, parent =>
			<div class="ed-font" tabindex="0" role="region" aria-label={tr!("data_font.region")}>
				<div ref=col class="ed-font-col"/>
			</div>
		);
		Self {
			root:    r.root,
			col:     r.col,
			bytes:   None,
			reading: None,
			state:   Rc::new(RefCell::new(FontState::new())),
		}
	}

	/// `.ed-font`, the view's root node.
	pub const fn root(&self) -> NodeId {
		self.root
	}

	/// Inspects font `bytes` on a background worker (`work::spawn`); cheap when
	/// the exact same `Arc` is already shown.
	pub fn show<A: 'static>(&mut self, ui: &mut Ui<A>, bytes: &Arc<[u8]>, waker: &Wake) {
		if self.bytes.as_ref().is_some_and(|b| Arc::ptr_eq(b, bytes)) {
			return;
		}
		self.clear(ui);
		self.bytes = Some(Arc::clone(bytes));
		self.reading =
			Some(work::spawn(ParseFontTask { bytes: Arc::clone(bytes), done: false }, waker.clone()));
		ui.add_class(self.root, "loading");
	}

	/// Whether background font parsing has finished.
	pub const fn settled(&self) -> bool {
		self.reading.is_none()
	}

	/// One-line summary for the file toolbar facts.
	pub fn summary(&self) -> String {
		let state = self.state.borrow();
		let Some(doc) = state.doc.as_ref() else {
			return String::new();
		};
		let Some(face) = state.active_face() else {
			return String::new();
		};
		let fmt = face.format_label(doc.format);
		let glyphs = tr!("data_font.glyphs_count", count = face.glyph_count);
		if doc.faces.len() > 1 {
			let faces = tr!("data_font.faces", count = doc.faces.len());
			format!("{fmt} · {faces} · {glyphs}")
		} else {
			format!("{fmt} · {glyphs}")
		}
	}

	/// Advances background parsing and mounts the inspector once ready.
	pub fn tick<A: EditorHost>(&mut self, ui: &mut Ui<A>) -> bool {
		let mut busy = false;
		if let Some(reading) = &self.reading {
			let mut out = None;
			let done = reading.drain(|res| out = Some(res));
			match out {
				Some(Ok(doc)) => {
					self.reading = None;
					self.draw(ui, doc);
				},
				Some(Err(error)) => {
					self.reading = None;
					self.fail(ui, &error);
				},
				None if done => {
					self.reading = None;
					self.fail(ui, &tr!("data_font.read_stopped"));
				},
				None => busy = true,
			}
		}
		#[cfg(wasm)]
		if busy {
			work::drive(ui);
		}
		busy
	}

	/// Releases resources before the view is unmounted or reset.
	pub fn release<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.clear(ui);
		self.bytes = None;
	}

	fn clear<A: 'static>(&mut self, ui: &mut Ui<A>) {
		self.reading = None;
		{
			let mut st = self.state.borrow_mut();
			st.doc = None;
			st.face_index = 0;
			st.variations.clear();
			st.glyph_query.clear();
			st.glyph_page = 0;
			st.face_host = None;
			st.sample_input = None;
			st.specimen_node = None;
			st.size_buttons.clear();
			st.axis_controls.clear();
			st.glyph_grid = None;
			st.glyph_nodes.clear();
			st.pager_label = None;
			st.pager_prev = None;
			st.pager_next = None;
		}
		ui.clear_children(self.col);
		ui.remove_class(self.root, "loading");
		ui.remove_class(self.root, "failed");
	}

	fn draw<A: EditorHost>(&self, ui: &mut Ui<A>, doc: FontDocument) {
		ui.remove_class(self.root, "loading");
		ui.clear_children(self.col);

		let face_count = doc.faces.len();
		let face_options: Vec<SelectOption<usize>> = doc
			.faces
			.iter()
			.enumerate()
			.map(|(i, f)| {
				let mut opt = SelectOption::new(i, f.display_label());
				if !f.axes.is_empty() {
					opt = opt.detail("VF");
				}
				opt
			})
			.collect();

		{
			let mut st = self.state.borrow_mut();
			st.doc = Some(doc);
			st.face_index = 0;
			st.glyph_query.clear();
			st.glyph_page = 0;
			st.reset_variations_for_active_face();
		}

		// Collection face picker bar when the font contains multiple faces.
		if face_count > 1 {
			let bar = ui!(ui, self.col =>
				<div class="ed-font-coll">
					<span class="ed-font-coll-lbl">{tr!("data_font.face")}</span>
					<span ref=picker class="ed-font-coll-pick"/>
					<span class="ed-font-coll-n">{tr!("data_font.faces", count = face_count)}</span>
				</div>
			);
			let state_cb = Rc::clone(&self.state);
			Select::<A, usize>::default()
				.options(face_options)
				.value(0)
				.label(tr!("data_font.face"))
				.sm(true)
				.on_change(move |app: &mut A, &idx: &usize| {
					{
						let mut st = state_cb.borrow_mut();
						if st.face_index == idx {
							return;
						}
						st.face_index = idx;
						st.glyph_page = 0;
						st.reset_variations_for_active_face();
					}
					rebuild_face(app.ui(), &state_cb);
				})
				.mount(ui, bar.picker);
		}

		let host = ui!(ui, self.col => <div class="ed-font-face"/>).root;
		self.state.borrow_mut().face_host = Some(host);
		rebuild_face(ui, &self.state);
	}

	fn fail<A: 'static>(&self, ui: &mut Ui<A>, why: &str) {
		tracing::warn!(error = why, "cannot read font");
		ui.remove_class(self.root, "loading");
		ui.add_class(self.root, "failed");
		ui.clear_children(self.col);
		ui!(ui, self.col =>
			<div class="ed-err" role="status">
				<span class="ed-err-ic"><i:type/></span>
				<div class="ed-err-t">{tr!("data_font.read_failed")}</div>
				<div class="ed-err-s">{why.to_owned()}</div>
			</div>
		);
	}
}

/// Rebuilds all face-specific inspector sections (hero, specimen, variable
/// axes, metrics, metadata names, glyph grid) inside `state.face_host`.
fn rebuild_face<A: EditorHost>(ui: &mut Ui<A>, state: &Rc<RefCell<FontState>>) {
	let (host, format, face, sample_text, sample_size, variations) = {
		let mut st = state.borrow_mut();
		let Some(host) = st.face_host else {
			return;
		};
		let Some(doc) = st.doc.as_ref() else {
			return;
		};
		let Some(face) = doc.faces.get(st.face_index).cloned() else {
			return;
		};
		let format = doc.format;
		let sample_text = st.sample_text.clone();
		let sample_size = st.sample_size;
		let variations = st.variations.clone();
		st.size_buttons.clear();
		st.axis_controls.clear();
		st.glyph_nodes.clear();
		st.specimen_node = None;
		st.sample_input = None;
		st.glyph_grid = None;
		st.pager_label = None;
		st.pager_prev = None;
		st.pager_next = None;
		(host, format, face, sample_text, sample_size, variations)
	};

	ui.clear_children(host);

	// 1. Hero header: family name, subfamily, format badge.
	let title = if !face.family.is_empty() {
		face.family.clone()
	} else if !face.full_name.is_empty() {
		face.full_name.clone()
	} else {
		face.display_label()
	};
	let fmt_badge = face.format_label(format);
	let hero = ui!(ui, host =>
		<div class="ed-font-hero">
			<div class="ed-font-hero-main">
				<div class="ed-font-title">{title}</div>
				<span ref=sub class="ed-font-sub"/>
			</div>
			<div class="ed-font-badges">
				<span class="ed-font-badge">{fmt_badge}</span>
				<span class="ed-font-badge muted">{tr!("data_font.glyphs_count", count = face.glyph_count)}</span>
			</div>
		</div>
	);
	if !face.subfamily.is_empty() {
		ui.set_text(hero.sub, &face.subfamily);
	}

	// 2. Editable specimen preview rendered directly from `skrifa` outlines.
	let spec_sec = ui!(ui, host =>
		<section class="ed-font-sec">
			<div class="ed-font-sec-head">
				<span class="ed-font-sec-t">{tr!("data_font.specimen")}</span>
				<div ref=sizes class="ed-font-sizes"/>
			</div>
			<div class="ed-font-spec-card">
				<input ref=sample_in class="ed-font-sample-in" autocomplete="off" spellcheck="false"
					aria-label={tr!("data_font.sample_input")}
					placeholder={tr!("data_font.sample_placeholder")}/>
				<div ref=canvas class="ed-font-specimen-canvas"/>
			</div>
		</section>
	);
	ui.set_input_value(spec_sec.sample_in, &sample_text);
	ui.set_painted(spec_sec.canvas, SpecimenPainted::new(state));

	{
		let state_in = Rc::clone(state);
		let sample_in = spec_sec.sample_in;
		ui.on(sample_in, EventKind::Input, move |app: &mut A, _| {
			let ui = app.ui();
			let text = ui.input_value(sample_in).to_owned();
			let canvas = {
				let mut st = state_in.borrow_mut();
				st.sample_text = text;
				st.specimen_gen = st.specimen_gen.wrapping_add(1);
				st.specimen_node
			};
			if let Some(canvas) = canvas {
				ui.update_painted::<SpecimenPainted, _>(canvas, |_| {});
			}
		});
	}

	let mut size_buttons = Vec::with_capacity(SAMPLE_SIZES.len());
	for &sz in SAMPLE_SIZES {
		let state_sz = Rc::clone(state);
		let active = (sz - sample_size).abs() < 0.5;
		let label = format!("{}px", sz as u32);
		let btn = ui!(ui, spec_sec.sizes =>
			<button class="ed-font-sz" class:on={active}
				on:pointerdown={|_app: &mut A, ev| ev.stop()}
				on:click={move |app: &mut A, _| {
					let ui = app.ui();
					let (canvas, buttons) = {
						let mut st = state_sz.borrow_mut();
						st.sample_size = sz;
						st.specimen_gen = st.specimen_gen.wrapping_add(1);
						(st.specimen_node, st.size_buttons.clone())
					};
					for (b_sz, b_node) in buttons {
						ui.toggle_class(b_node, "on", (b_sz - sz).abs() < 0.5);
					}
					if let Some(canvas) = canvas {
						ui.update_painted::<SpecimenPainted, _>(canvas, |_| {});
					}
				}}>{label}</button>
		)
		.root;
		size_buttons.push((sz, btn));
	}

	{
		let mut st = state.borrow_mut();
		st.sample_input = Some(spec_sec.sample_in);
		st.specimen_node = Some(spec_sec.canvas);
		st.size_buttons = size_buttons;
	}

	// 3. Live variable axis sliders (when the face is a variable font).
	if !face.axes.is_empty() {
		let state_reset = Rc::clone(state);
		let axes_sec = ui!(ui, host =>
			<section class="ed-font-sec">
				<div class="ed-font-sec-head">
					<span class="ed-font-sec-t">{tr!("data_font.axes")}</span>
					<button class="ed-font-reset"
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| {
							let ui = app.ui();
							let (controls, canvas, glyph_nodes) = {
								let mut st = state_reset.borrow_mut();
								st.reset_variations_for_active_face();
								(
									st.axis_controls.clone(),
									st.specimen_node,
									st.glyph_nodes.clone(),
								)
							};
							for (handle, val_node, def) in controls {
								handle.set_value(ui, f64::from(def));
								ui.set_text(val_node, &format_axis_value(def));
							}
							if let Some(canvas) = canvas {
								ui.update_painted::<SpecimenPainted, _>(canvas, |_| {});
							}
							for node in glyph_nodes {
								ui.mark_paint(node);
							}
						}}>{tr!("data_font.reset_axes")}</button>
				</div>
				<div ref=list class="ed-font-axes"/>
			</section>
		);

		let mut axis_controls = Vec::with_capacity(face.axes.len());
		for (axis_idx, axis) in face.axes.iter().enumerate() {
			let cur = variations.get(axis_idx).map_or(axis.default, |&(_, v)| v);
			let row = ui!(ui, axes_sec.list =>
				<div class="ed-font-axis">
					<div class="ed-font-axis-meta">
						<span class="ed-font-axis-name">{axis.name.clone()}</span>
						<span class="ed-font-axis-tag">{axis.tag_str.clone()}</span>
					</div>
					<span ref=slider_slot class="ed-font-axis-sld"/>
					<span ref=val_node class="ed-font-axis-val">{format_axis_value(cur)}</span>
				</div>
			);
			let state_ax = Rc::clone(state);
			let val_node = row.val_node;
			let min = f64::from(axis.min);
			let max = f64::from(axis.max);
			let span = (max - min).abs();
			let handle = Slider::<A>::continuous(axis.name.clone(), min, max, f64::from(cur))
				.on_input(move |app: &mut A, &val: &f64| {
					let snapped = if span >= 50.0 {
						val.round() as f32
					} else {
						((val * 10.0).round() / 10.0) as f32
					};
					let ui = app.ui();
					ui.set_text(val_node, &format_axis_value(snapped));
					let (canvas, glyph_nodes) = {
						let mut st = state_ax.borrow_mut();
						if let Some(slot) = st.variations.get_mut(axis_idx) {
							slot.1 = snapped;
						}
						st.variation_gen = st.variation_gen.wrapping_add(1);
						st.specimen_gen = st.specimen_gen.wrapping_add(1);
						(st.specimen_node, st.glyph_nodes.clone())
					};
					if let Some(canvas) = canvas {
						ui.update_painted::<SpecimenPainted, _>(canvas, |_| {});
					}
					for node in glyph_nodes {
						ui.mark_paint(node);
					}
				})
				.mount(ui, row.slider_slot);
			axis_controls.push((handle, val_node, axis.default));
		}
		state.borrow_mut().axis_controls = axis_controls;
	}

	// 4. Metrics & Metadata side-by-side grid.
	let info_sec = ui!(ui, host =>
		<div class="ed-font-info-grid">
			<section class="ed-font-sec">
				<div class="ed-font-sec-head">
					<span class="ed-font-sec-t">{tr!("data_font.metrics")}</span>
				</div>
				<div ref=metrics class="ed-font-metrics"/>
			</section>
			<section class="ed-font-sec">
				<div class="ed-font-sec-head">
					<span class="ed-font-sec-t">{tr!("data_font.names")}</span>
				</div>
				<dl ref=names class="ed-font-dl"/>
			</section>
		</div>
	);

	let metric_items: Vec<(std::borrow::Cow<'static, str>, String)> = vec![
		(tr!("data_font.upem"), face.upem.to_string()),
		(tr!("data_font.ascender"), format_metric(face.ascender)),
		(tr!("data_font.descender"), format_metric(face.descender)),
		(tr!("data_font.line_gap"), format_metric(face.line_gap)),
		(
			tr!("data_font.cap_height"),
			face
				.cap_height
				.map_or_else(|| String::from("—"), format_metric),
		),
		(
			tr!("data_font.x_height"),
			face
				.x_height
				.map_or_else(|| String::from("—"), format_metric),
		),
		(tr!("data_font.glyph_count"), face.glyph_count.to_string()),
		(tr!("data_font.format"), String::from(fmt_badge)),
	];
	for (label, value) in metric_items {
		ui!(ui, info_sec.metrics =>
			<div class="ed-font-metric">
				<span class="ed-font-metric-l">{label}</span>
				<span class="ed-font-metric-v">{value}</span>
			</div>
		);
	}

	let name_rows: Vec<(std::borrow::Cow<'static, str>, &str)> = vec![
		(tr!("data_font.family"), &face.family),
		(tr!("data_font.subfamily"), &face.subfamily),
		(tr!("data_font.full_name"), &face.full_name),
		(tr!("data_font.postscript_name"), &face.postscript_name),
		(tr!("data_font.version"), &face.version),
		(tr!("data_font.designer"), &face.designer),
		(tr!("data_font.manufacturer"), &face.manufacturer),
		(tr!("data_font.license"), &face.license),
		(tr!("data_font.copyright"), &face.copyright),
	];
	for (label, value) in name_rows {
		if value.is_empty() {
			continue;
		}
		ui!(ui, info_sec.names => <dt>{label}</dt>);
		ui!(ui, info_sec.names => <dd>{value.to_owned()}</dd>);
	}

	// 5. Filterable, paginated Glyph Grid.
	let state_prev = Rc::clone(state);
	let state_next = Rc::clone(state);
	let glyph_sec = ui!(ui, host =>
		<section class="ed-font-sec">
			<div class="ed-font-sec-head ed-font-glyphs-head">
				<span class="ed-font-sec-t">{tr!("data_font.glyphs")}</span>
				<input ref=filter class="ed-font-filter" autocomplete="off" spellcheck="false"
					aria-label={tr!("data_font.filter_glyphs")}
					placeholder={tr!("data_font.filter_glyphs")}/>
				<div class="ed-font-pager">
					<button ref=prev class="ed-font-pg-btn"
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| {
							let moved = {
								let mut st = state_prev.borrow_mut();
								if st.glyph_page > 0 {
									st.glyph_page -= 1;
									true
								} else {
									false
								}
							};
							if moved {
								rebuild_glyph_page(app.ui(), &state_prev);
							}
						}}>{tr!("data_font.prev_page")}</button>
					<span ref=pg_lbl class="ed-font-pg-lbl"/>
					<button ref=next class="ed-font-pg-btn"
						on:pointerdown={|_app: &mut A, ev| ev.stop()}
						on:click={move |app: &mut A, _| {
							let moved = {
								let mut st = state_next.borrow_mut();
								let total = st.filtered_glyph_indices().len();
								let pages = total.div_ceil(GLYPHS_PER_PAGE).max(1);
								if st.glyph_page + 1 < pages {
									st.glyph_page += 1;
									true
								} else {
									false
								}
							};
							if moved {
								rebuild_glyph_page(app.ui(), &state_next);
							}
						}}>{tr!("data_font.next_page")}</button>
				</div>
			</div>
			<div ref=grid class="ed-font-glyphs-grid"/>
		</section>
	);

	{
		let state_filter = Rc::clone(state);
		let filter_node = glyph_sec.filter;
		let initial_q = state.borrow().glyph_query.clone();
		ui.set_input_value(filter_node, &initial_q);
		ui.on(filter_node, EventKind::Input, move |app: &mut A, _| {
			let q = app.ui().input_value(filter_node).to_owned();
			{
				let mut st = state_filter.borrow_mut();
				st.glyph_query = q;
				st.glyph_page = 0;
			}
			rebuild_glyph_page(app.ui(), &state_filter);
		});
	}

	{
		let mut st = state.borrow_mut();
		st.glyph_grid = Some(glyph_sec.grid);
		st.pager_label = Some(glyph_sec.pg_lbl);
		st.pager_prev = Some(glyph_sec.prev);
		st.pager_next = Some(glyph_sec.next);
	}
	rebuild_glyph_page(ui, state);
}

/// Populates the current page of `.ed-font-glyphs-grid` with live-painted
/// vector glyph cards.
fn rebuild_glyph_page<A: EditorHost>(ui: &mut Ui<A>, state: &Rc<RefCell<FontState>>) {
	let (grid, pg_lbl, prev, next, page, pages, items) = {
		let mut st = state.borrow_mut();
		let Some(grid) = st.glyph_grid else {
			return;
		};
		let indices = st.filtered_glyph_indices();
		let pages = indices.len().div_ceil(GLYPHS_PER_PAGE).max(1);
		if st.glyph_page >= pages {
			st.glyph_page = pages - 1;
		}
		let start = st.glyph_page * GLYPHS_PER_PAGE;
		let end = (start + GLYPHS_PER_PAGE).min(indices.len());
		let items: Vec<(u32, Option<char>, Option<String>)> =
			st.active_face().map_or_else(Vec::new, |face| {
				indices[start..end]
					.iter()
					.map(|&idx| {
						let g = &face.glyphs[idx];
						(g.id, g.codepoint, g.name.clone())
					})
					.collect()
			});
		st.glyph_nodes.clear();
		(grid, st.pager_label, st.pager_prev, st.pager_next, st.glyph_page, pages, items)
	};

	ui.clear_children(grid);
	if let Some(lbl) = pg_lbl {
		ui.set_text(lbl, &tr!("data_font.page_of", page = page + 1, pages = pages));
	}
	if let Some(prev) = prev {
		ui.set_attr(prev, "disabled", page == 0);
	}
	if let Some(next) = next {
		ui.set_attr(next, "disabled", page + 1 >= pages);
	}

	if items.is_empty() {
		ui!(ui, grid => <div class="ed-font-empty">{tr!("data_font.no_glyphs")}</div>);
		return;
	}

	let mut glyph_nodes = Vec::with_capacity(items.len());
	for (gid, codepoint, name) in items {
		let cp_text =
			codepoint.map_or_else(|| format!("#{gid}"), |ch| format!("U+{:04X}", u32::from(ch)));
		let sub_text = name.unwrap_or_else(|| format!("gid {gid}"));
		let tip = if let Some(ch) = codepoint {
			format!("{ch}  {cp_text}  {sub_text} (#{gid})")
		} else {
			format!("{sub_text} (#{gid})")
		};
		let state_click = Rc::clone(state);
		let cell = ui!(ui, grid =>
			<button class="ed-font-glyph" title={tip}
				on:pointerdown={|_app: &mut A, ev| ev.stop()}
				on:click={move |app: &mut A, _| {
					let Some(ch) = codepoint else {
						return;
					};
					let ui = app.ui();
					let (input, canvas, new_text) = {
						let mut st = state_click.borrow_mut();
						st.sample_text.push(ch);
						st.specimen_gen = st.specimen_gen.wrapping_add(1);
						(st.sample_input, st.specimen_node, st.sample_text.clone())
					};
					if let Some(input) = input {
						ui.set_input_value(input, &new_text);
					}
					if let Some(canvas) = canvas {
						ui.update_painted::<SpecimenPainted, _>(canvas, |_| {});
					}
				}}>
				<div ref=vec_box class="ed-font-glyph-vec"/>
				<span class="ed-font-glyph-cp">{cp_text}</span>
				<span class="ed-font-glyph-nm">{sub_text}</span>
			</button>
		);
		ui.set_painted(cell.vec_box, GlyphCellPainted::new(state, gid));
		glyph_nodes.push(cell.vec_box);
	}
	state.borrow_mut().glyph_nodes = glyph_nodes;
}

/// Formats an axis coordinate cleanly without trailing `.0` noise.
fn format_axis_value(v: f32) -> String {
	if (v - v.round()).abs() < 0.05 {
		format!("{}", v.round() as i32)
	} else {
		format!("{v:.1}")
	}
}

/// Formats an unscaled metric value cleanly.
fn format_metric(v: f32) -> String {
	if (v - v.round()).abs() < 0.05 {
		format!("{}", v.round() as i32)
	} else {
		format!("{v:.1}")
	}
}

// ------------------------------------------------------------- GPU painters

/// Painted canvas drawing the live editable sample text directly from `skrifa`
/// outlines with typographic guide lines.
struct SpecimenPainted {
	state:        Rc<RefCell<FontState>>,
	cached_gen:   u64,
	cached_width: f32,
	layout:       Option<SampleLayout>,
}

impl SpecimenPainted {
	fn new(state: &Rc<RefCell<FontState>>) -> Self {
		Self {
			state:        Rc::clone(state),
			cached_gen:   u64::MAX,
			cached_width: -1.0,
			layout:       None,
		}
	}

	fn ensure_layout(&mut self, width: f32) {
		let st = self.state.borrow();
		let width_q = width.max(120.0).round();
		if self.layout.is_some()
			&& self.cached_gen == st.specimen_gen
			&& (self.cached_width - width_q).abs() < 1.0
		{
			return;
		}
		self.cached_gen = st.specimen_gen;
		self.cached_width = width_q;
		self.layout = st.doc.as_ref().map(|doc| {
			build_sample_layout(
				&doc.sfnt,
				st.face_index as u32,
				&st.sample_text,
				st.sample_size,
				width_q,
				&st.variations,
			)
		});
	}
}

impl Painted for SpecimenPainted {
	fn measure(
		&self,
		_doc: &Document,
		_node: NodeId,
		known: [Option<f32>; 2],
		avail: [AvailableSpace; 2],
	) -> Option<Size> {
		let width = known[0]
			.or(match avail[0] {
				AvailableSpace::Definite(w) => Some(w),
				_ => None,
			})
			.unwrap_or(520.0)
			.max(120.0);
		let st = self.state.borrow();
		let h = st.doc.as_ref().map_or(st.sample_size * 1.8, |doc| {
			build_sample_layout(
				&doc.sfnt,
				st.face_index as u32,
				&st.sample_text,
				st.sample_size,
				width,
				&st.variations,
			)
			.height
		});
		Some(Size::new(width, h))
	}

	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		self.ensure_layout(cx.content.w);
		let Some(layout) = self.layout.as_ref() else {
			return;
		};
		let origin = cx.content.origin();
		let ink = cx.style.color(P::Color);
		let base_guide = Paint::Solid(ink.with_alpha(ink.a() * 0.12));
		let ext_guide = Paint::Solid(ink.with_alpha(ink.a() * 0.06));
		let line_w = (cx.content.w - 16.0).max(0.0);

		for line in &layout.lines {
			let base_y = origin.y + line.baseline_y;
			let cap_y = origin.y + line.cap_y;
			let desc_y = origin.y + line.desc_y;
			cx.scene
				.fill(Rect::new(origin.x + 8.0, base_y, line_w, 1.0), Radii::ZERO, &base_guide);
			cx.scene
				.fill(Rect::new(origin.x + 8.0, cap_y, line_w, 1.0), Radii::ZERO, &ext_guide);
			cx.scene
				.fill(Rect::new(origin.x + 8.0, desc_y, line_w, 1.0), Radii::ZERO, &ext_guide);
		}

		if let Some(path) = &layout.path {
			cx.scene.fill_path(
				path,
				FillRule::NonZero,
				Affine2::from_translation(Vec2::new(origin.x, origin.y)),
				&Paint::Solid(ink),
			);
		}
	}
}

/// Painted glyph preview inside one cell of the paginated glyph grid.
struct GlyphCellPainted {
	state:      Rc<RefCell<FontState>>,
	glyph_id:   u32,
	cached_gen: u64,
	cached_sz:  (u32, u32),
	path:       Option<Path>,
}

impl GlyphCellPainted {
	fn new(state: &Rc<RefCell<FontState>>, glyph_id: u32) -> Self {
		Self {
			state: Rc::clone(state),
			glyph_id,
			cached_gen: u64::MAX,
			cached_sz: (0, 0),
			path: None,
		}
	}
}

impl Painted for GlyphCellPainted {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let w = cx.content.w;
		let h = cx.content.h;
		if w <= 2.0 || h <= 2.0 {
			return;
		}
		let sz_key = (w.round() as u32, h.round() as u32);
		let st = self.state.borrow();
		if self.cached_gen != st.variation_gen || self.cached_sz != sz_key {
			self.cached_gen = st.variation_gen;
			self.cached_sz = sz_key;
			self.path = st.doc.as_ref().and_then(|doc| {
				build_glyph_cell_outline(
					&doc.sfnt,
					st.face_index as u32,
					self.glyph_id,
					w,
					h,
					&st.variations,
				)
			});
		}
		if let Some(path) = &self.path {
			let ink = cx.style.color(P::Color);
			let origin = cx.content.origin();
			cx.scene.fill_path(
				path,
				FillRule::NonZero,
				Affine2::from_translation(Vec2::new(origin.x, origin.y)),
				&Paint::Solid(ink),
			);
		}
	}
}

// ------------------------------------------------------------ worker task

/// Parses font bytes off the UI thread.
struct ParseFontTask {
	bytes: Arc<[u8]>,
	done:  bool,
}

impl work::Task for ParseFontTask {
	type Out = Result<FontDocument, String>;

	fn run(&mut self, _budget: &work::Budget, out: &mut Vec<Self::Out>) -> bool {
		if !self.done {
			self.done = true;
			out.push(super::parse(&self.bytes).map_err(|e| e.to_string()));
		}
		true
	}
}
