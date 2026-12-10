//! PDF content-stream interpreter compiling raw page/Form operators into
//! [`OperatorList`] and raw positioned text runs for
//! [`crate::text::TextContent`].

use std::sync::Arc;

use stencil_color::Rgba;
use stencil_hash::HashMap;
use stencil_math::{Affine2, Rect, Vec2};
use stencil_path::{FillRule, LineCap, LineJoin, PathBuilder};

use crate::{
	color::ColorSpace,
	error::Result,
	font::{DecodedChar, PdfFont},
	image::{decode_image_xobject, decode_inline_image},
	object::{Dict, ObjRef, Object, Stream, object_to_matrix, object_to_rect},
	ops::{
		FallbackFont, Op, OperatorList, PdfBlendMode, PdfPaint, PositionedGlyph, RenderingIntent,
		SoftMask, TextRenderingMode, TilingPattern,
	},
	parser::{ContentToken, parse_content_tokens},
	shading::Shading,
	text::TextChar,
	xref::XRef,
};

const MAX_GSTATE_STACK: usize = 256;
const MAX_RECURSION_DEPTH: usize = 16;

/// A contiguous raw text run recorded during content-stream interpretation for
/// text extraction.
#[derive(Clone, Debug)]
pub(crate) struct RawTextRun {
	pub font_name:      Arc<str>,
	pub is_vertical:    bool,
	pub font_size:      f32,
	pub transform:      Affine2,
	pub baseline_start: Vec2,
	pub baseline_end:   Vec2,
	pub baseline_dir:   Vec2,
	pub chars:          Vec<TextChar>,
}

/// Interprets a PDF content stream into a compiled [`OperatorList`].
pub fn interpret_content(
	content: &[u8],
	resources: Option<&Dict>,
	xref: &XRef,
	initial_ctm: Affine2,
) -> Result<OperatorList> {
	let mut font_cache = FontCache::default();
	let mut type3_cache = Type3Cache::default();
	let mut ops = OperatorList::new();
	let mut text_runs = Vec::new();
	interpret_inner(
		content,
		resources,
		xref,
		initial_ctm,
		0,
		false,
		&mut font_cache,
		&mut type3_cache,
		&mut ops,
		&mut text_runs,
	);
	Ok(ops)
}

/// Interprets a PDF content stream into both an [`OperatorList`] and raw
/// positioned text runs.
pub(crate) fn interpret_content_with_text(
	content: &[u8],
	resources: Option<&Dict>,
	xref: &XRef,
	initial_ctm: Affine2,
) -> (OperatorList, Vec<RawTextRun>) {
	let mut font_cache = FontCache::default();
	let mut type3_cache = Type3Cache::default();
	let mut ops = OperatorList::new();
	let mut text_runs = Vec::new();
	interpret_inner(
		content,
		resources,
		xref,
		initial_ctm,
		0,
		true,
		&mut font_cache,
		&mut type3_cache,
		&mut ops,
		&mut text_runs,
	);
	(ops, text_runs)
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum FontCacheKey {
	Ref(ObjRef),
	Named(usize, Arc<str>),
}

#[derive(Default)]
struct FontCache {
	by_key: HashMap<FontCacheKey, Arc<PdfFont>>,
}

#[derive(Default)]
struct Type3Cache {
	by_glyph: HashMap<(usize, u32), Arc<OperatorList>>,
}

#[derive(Clone)]
struct GraphicsState {
	ctm:          Affine2,
	line_width:   f32,
	line_cap:     LineCap,
	line_join:    LineJoin,
	miter_limit:  f32,
	dash_array:   Arc<[f32]>,
	dash_phase:   f32,
	intent:       RenderingIntent,
	flatness:     f32,
	fill_alpha:   f32,
	stroke_alpha: f32,
	blend_mode:   PdfBlendMode,
	fill_cs:      ColorSpace,
	stroke_cs:    ColorSpace,
	fill_paint:   PdfPaint,
	stroke_paint: PdfPaint,
	// Text state (part of the PDF graphics state stack per ISO 32000-1 Table 52)
	char_space:   f32,
	word_space:   f32,
	h_scale:      f32,
	leading:      f32,
	font:         Option<Arc<PdfFont>>,
	font_name:    Arc<str>,
	font_size:    f32,
	render_mode:  TextRenderingMode,
	rise:         f32,
}

impl GraphicsState {
	fn initial(initial_ctm: Affine2, xref: &XRef) -> Self {
		let gray_cs = device_color_space("DeviceGray", xref);
		Self {
			ctm:          initial_ctm,
			line_width:   1.0,
			line_cap:     LineCap::Butt,
			line_join:    LineJoin::Miter,
			miter_limit:  10.0,
			dash_array:   Arc::from([]),
			dash_phase:   0.0,
			intent:       RenderingIntent::RelativeColorimetric,
			flatness:     1.0,
			fill_alpha:   1.0,
			stroke_alpha: 1.0,
			blend_mode:   PdfBlendMode::Normal,
			fill_cs:      gray_cs.clone(),
			stroke_cs:    gray_cs,
			fill_paint:   PdfPaint::Solid(Rgba::BLACK),
			stroke_paint: PdfPaint::Solid(Rgba::BLACK),
			char_space:   0.0,
			word_space:   0.0,
			h_scale:      1.0,
			leading:      0.0,
			font:         None,
			font_name:    Arc::from(""),
			font_size:    12.0,
			render_mode:  TextRenderingMode::Fill,
			rise:         0.0,
		}
	}
}

fn device_color_space(name: &str, xref: &XRef) -> ColorSpace {
	let obj = Object::Name(Arc::from(name));
	ColorSpace::parse(&obj, None, xref).expect("built-in device color spaces always parse")
}

#[expect(clippy::too_many_arguments, reason = "internal recursive interpreter state")]
fn interpret_inner(
	content: &[u8],
	resources: Option<&Dict>,
	xref: &XRef,
	initial_ctm: Affine2,
	depth: usize,
	collect_text: bool,
	font_cache: &mut FontCache,
	type3_cache: &mut Type3Cache,
	ops: &mut OperatorList,
	text_runs: &mut Vec<RawTextRun>,
) {
	if depth > MAX_RECURSION_DEPTH || content.is_empty() {
		return;
	}

	let tokens = parse_content_tokens(content);
	let mut operands: Vec<Object> = Vec::with_capacity(16);
	let mut state = GraphicsState::initial(initial_ctm, xref);
	let mut stack: Vec<GraphicsState> = Vec::new();

	let mut path = PathBuilder::new();
	let mut current_point: Option<Vec2> = None;
	let mut subpath_start: Option<Vec2> = None;
	let mut pending_clip: Option<FillRule> = None;

	let mut text_matrix = Affine2::IDENTITY;
	let mut text_line_matrix = Affine2::IDENTITY;

	let scope_id = resources.map_or(0usize, |d| std::ptr::from_ref(d) as usize);

	for token in tokens {
		match token {
			ContentToken::Object(obj) => {
				operands.push(obj);
			},
			ContentToken::InlineImage { dict, data } => {
				if let Ok(img) = decode_inline_image(&dict, &data, resources, xref) {
					ops.push(Op::Image(Arc::new(img)));
				}
				operands.clear();
			},
			ContentToken::Operator(op) => {
				match op.as_str() {
					// ---- Graphics state stack & parameters ----
					"q" => {
						if stack.len() < MAX_GSTATE_STACK {
							stack.push(state.clone());
							ops.push(Op::Save);
						}
					},
					"Q" => {
						if let Some(prev) = stack.pop() {
							state = prev;
							ops.push(Op::Restore);
						}
					},
					"cm" => {
						if let Some([a, b, c, d, e, f]) = take_f32s::<6>(&operands) {
							let m = Affine2::from_cols_array(&[a, b, c, d, e, f]);
							state.ctm *= m;
							ops.push(Op::Transform(m));
						}
					},
					"w" => {
						if let Some(lw) = last_f32(&operands) {
							let lw = lw.max(0.0);
							state.line_width = lw;
							ops.push(Op::SetLineWidth(lw));
						}
					},
					"J" => {
						if let Some(code) = last_i64(&operands) {
							let cap = match code {
								1 => LineCap::Round,
								2 => LineCap::Square,
								_ => LineCap::Butt,
							};
							state.line_cap = cap;
							ops.push(Op::SetLineCap(cap));
						}
					},
					"j" => {
						if let Some(code) = last_i64(&operands) {
							let join = match code {
								1 => LineJoin::Round,
								2 => LineJoin::Bevel,
								_ => LineJoin::Miter,
							};
							state.line_join = join;
							ops.push(Op::SetLineJoin(join));
						}
					},
					"M" => {
						if let Some(ml) = last_f32(&operands) {
							let ml = ml.max(1.0);
							state.miter_limit = ml;
							ops.push(Op::SetMiterLimit(ml));
						}
					},
					"d" => {
						if operands.len() >= 2
							&& let Some(arr) = operands[operands.len() - 2].as_array()
							&& let Some(phase) = operands[operands.len() - 1].as_f32()
						{
							let dashes: Vec<f32> = arr
								.iter()
								.filter_map(Object::as_f32)
								.map(|v| v.max(0.0))
								.collect();
							let arc: Arc<[f32]> = Arc::from(dashes);
							state.dash_array = Arc::clone(&arc);
							state.dash_phase = phase;
							ops.push(Op::SetDash { array: arc, phase });
						}
					},
					"ri" => {
						if let Some(name) = last_name(&operands) {
							state.intent = RenderingIntent::from_name(name);
						}
					},
					"i" => {
						if let Some(fl) = last_f32(&operands) {
							state.flatness = fl.clamp(0.0, 100.0);
						}
					},
					"gs" => {
						if let Some(name) = last_name(&operands) {
							apply_ext_gstate(
								name,
								resources,
								xref,
								depth,
								&mut state,
								font_cache,
								type3_cache,
								ops,
							);
						}
					},

					// ---- Path construction ----
					"m" => {
						if let Some([x, y]) = take_f32s::<2>(&operands) {
							let p = Vec2::new(x, y);
							path.move_to(p);
							current_point = Some(p);
							subpath_start = Some(p);
						}
					},
					"l" => {
						if let Some([x, y]) = take_f32s::<2>(&operands) {
							let p = Vec2::new(x, y);
							if current_point.is_none() {
								path.move_to(p);
								subpath_start = Some(p);
							} else {
								path.line_to(p);
							}
							current_point = Some(p);
						}
					},
					"c" => {
						if let Some([x1, y1, x2, y2, x3, y3]) = take_f32s::<6>(&operands) {
							let p3 = Vec2::new(x3, y3);
							path.cubic_to(Vec2::new(x1, y1), Vec2::new(x2, y2), p3);
							current_point = Some(p3);
						}
					},
					"v" => {
						if let Some([x2, y2, x3, y3]) = take_f32s::<4>(&operands) {
							let c2 = Vec2::new(x2, y2);
							let p3 = Vec2::new(x3, y3);
							let c1 = current_point.unwrap_or(c2);
							path.cubic_to(c1, c2, p3);
							current_point = Some(p3);
						}
					},
					"y" => {
						if let Some([x1, y1, x3, y3]) = take_f32s::<4>(&operands) {
							let c1 = Vec2::new(x1, y1);
							let p3 = Vec2::new(x3, y3);
							path.cubic_to(c1, p3, p3);
							current_point = Some(p3);
						}
					},
					"h" => {
						path.close();
						current_point = subpath_start;
					},
					"re" => {
						if let Some([x, y, w, h]) = take_f32s::<4>(&operands) {
							let p0 = Vec2::new(x, y);
							path.move_to(p0);
							path.line_to(Vec2::new(x + w, y));
							path.line_to(Vec2::new(x + w, y + h));
							path.line_to(Vec2::new(x, y + h));
							path.close();
							current_point = Some(p0);
							subpath_start = Some(p0);
						}
					},

					// ---- Clipping ----
					"W" => pending_clip = Some(FillRule::NonZero),
					"W*" => pending_clip = Some(FillRule::EvenOdd),

					// ---- Path painting & ending ----
					"S" => finish_path(
						&mut path,
						&mut current_point,
						&mut subpath_start,
						&mut pending_clip,
						false,
						None,
						true,
						ops,
					),
					"s" => finish_path(
						&mut path,
						&mut current_point,
						&mut subpath_start,
						&mut pending_clip,
						true,
						None,
						true,
						ops,
					),
					"f" | "F" => finish_path(
						&mut path,
						&mut current_point,
						&mut subpath_start,
						&mut pending_clip,
						false,
						Some(FillRule::NonZero),
						false,
						ops,
					),
					"f*" => finish_path(
						&mut path,
						&mut current_point,
						&mut subpath_start,
						&mut pending_clip,
						false,
						Some(FillRule::EvenOdd),
						false,
						ops,
					),
					"B" => finish_path(
						&mut path,
						&mut current_point,
						&mut subpath_start,
						&mut pending_clip,
						false,
						Some(FillRule::NonZero),
						true,
						ops,
					),
					"B*" => finish_path(
						&mut path,
						&mut current_point,
						&mut subpath_start,
						&mut pending_clip,
						false,
						Some(FillRule::EvenOdd),
						true,
						ops,
					),
					"b" => finish_path(
						&mut path,
						&mut current_point,
						&mut subpath_start,
						&mut pending_clip,
						true,
						Some(FillRule::NonZero),
						true,
						ops,
					),
					"b*" => finish_path(
						&mut path,
						&mut current_point,
						&mut subpath_start,
						&mut pending_clip,
						true,
						Some(FillRule::EvenOdd),
						true,
						ops,
					),
					"n" => finish_path(
						&mut path,
						&mut current_point,
						&mut subpath_start,
						&mut pending_clip,
						false,
						None,
						false,
						ops,
					),

					// ---- Colors & color spaces ----
					"G" => {
						if let Some(g) = last_f32(&operands) {
							let g = g.clamp(0.0, 1.0);
							state.stroke_cs = device_color_space("DeviceGray", xref);
							let paint = PdfPaint::Solid(Rgba::new(g, g, g, 1.0));
							state.stroke_paint = paint.clone();
							ops.push(Op::SetStrokePaint(paint));
						}
					},
					"g" => {
						if let Some(g) = last_f32(&operands) {
							let g = g.clamp(0.0, 1.0);
							state.fill_cs = device_color_space("DeviceGray", xref);
							let paint = PdfPaint::Solid(Rgba::new(g, g, g, 1.0));
							state.fill_paint = paint.clone();
							ops.push(Op::SetFillPaint(paint));
						}
					},
					"RG" => {
						if let Some([r, g, b]) = take_f32s::<3>(&operands) {
							state.stroke_cs = device_color_space("DeviceRGB", xref);
							let paint = PdfPaint::Solid(Rgba::new(
								r.clamp(0.0, 1.0),
								g.clamp(0.0, 1.0),
								b.clamp(0.0, 1.0),
								1.0,
							));
							state.stroke_paint = paint.clone();
							ops.push(Op::SetStrokePaint(paint));
						}
					},
					"rg" => {
						if let Some([r, g, b]) = take_f32s::<3>(&operands) {
							state.fill_cs = device_color_space("DeviceRGB", xref);
							let paint = PdfPaint::Solid(Rgba::new(
								r.clamp(0.0, 1.0),
								g.clamp(0.0, 1.0),
								b.clamp(0.0, 1.0),
								1.0,
							));
							state.fill_paint = paint.clone();
							ops.push(Op::SetFillPaint(paint));
						}
					},
					"K" => {
						if let Some([c, m, y, k]) = take_f32s::<4>(&operands) {
							let cs = device_color_space("DeviceCMYK", xref);
							let rgba = cs.to_rgba(&[c, m, y, k]);
							state.stroke_cs = cs;
							let paint = PdfPaint::Solid(rgba);
							state.stroke_paint = paint.clone();
							ops.push(Op::SetStrokePaint(paint));
						}
					},
					"k" => {
						if let Some([c, m, y, k]) = take_f32s::<4>(&operands) {
							let cs = device_color_space("DeviceCMYK", xref);
							let rgba = cs.to_rgba(&[c, m, y, k]);
							state.fill_cs = cs;
							let paint = PdfPaint::Solid(rgba);
							state.fill_paint = paint.clone();
							ops.push(Op::SetFillPaint(paint));
						}
					},
					"CS" => {
						if let Some(cs_obj) = operands.last()
							&& let Ok(cs) = resolve_color_space(cs_obj, resources, xref)
						{
							if !cs.is_pattern() {
								let def = cs.default_color();
								let paint = PdfPaint::Solid(cs.to_rgba(&def));
								state.stroke_paint = paint.clone();
								ops.push(Op::SetStrokePaint(paint));
							}
							state.stroke_cs = cs;
						}
					},
					"cs" => {
						if let Some(cs_obj) = operands.last()
							&& let Ok(cs) = resolve_color_space(cs_obj, resources, xref)
						{
							if !cs.is_pattern() {
								let def = cs.default_color();
								let paint = PdfPaint::Solid(cs.to_rgba(&def));
								state.fill_paint = paint.clone();
								ops.push(Op::SetFillPaint(paint));
							}
							state.fill_cs = cs;
						}
					},
					"SC" | "SCN" => {
						if let Some(paint) = resolve_scn_paint(
							&operands,
							&state.stroke_cs,
							resources,
							xref,
							depth,
							font_cache,
							type3_cache,
						) {
							state.stroke_paint = paint.clone();
							ops.push(Op::SetStrokePaint(paint));
						}
					},
					"sc" | "scn" => {
						if let Some(paint) = resolve_scn_paint(
							&operands,
							&state.fill_cs,
							resources,
							xref,
							depth,
							font_cache,
							type3_cache,
						) {
							state.fill_paint = paint.clone();
							ops.push(Op::SetFillPaint(paint));
						}
					},

					// ---- Shading ----
					"sh" => {
						if let Some(name) = last_name(&operands)
							&& let Some(sh_obj) = lookup_resource(resources, "Shading", name, xref)
							&& let Ok(shading) = Shading::parse(&sh_obj, resources, xref)
						{
							ops.push(Op::Shading(Arc::new(shading)));
						}
					},

					// ---- XObjects ----
					"Do" => {
						if let Some(name) = last_name(&operands) {
							execute_xobject(
								name,
								resources,
								xref,
								state.ctm,
								depth,
								collect_text,
								font_cache,
								type3_cache,
								ops,
								text_runs,
							);
						}
					},

					// ---- Text object & state ----
					"BT" => {
						text_matrix = Affine2::IDENTITY;
						text_line_matrix = Affine2::IDENTITY;
					},
					"ET" => {},
					"Tc" => {
						if let Some(v) = last_f32(&operands) {
							state.char_space = v;
						}
					},
					"Tw" => {
						if let Some(v) = last_f32(&operands) {
							state.word_space = v;
						}
					},
					"Tz" => {
						if let Some(v) = last_f32(&operands) {
							state.h_scale = v * 0.01;
						}
					},
					"TL" => {
						if let Some(v) = last_f32(&operands) {
							state.leading = v;
						}
					},
					"Tf" => {
						if operands.len() >= 2
							&& let Some(name) = operands[operands.len() - 2].as_name()
							&& let Some(size) = operands[operands.len() - 1].as_f32()
						{
							state.font_size = size;
							state.font_name = Arc::from(name);
							state.font = resolve_font(name, scope_id, resources, xref, font_cache);
							if let Some(f) = &state.font
								&& !f.name().is_empty()
							{
								state.font_name = Arc::from(f.name());
							}
						}
					},
					"Tr" => {
						if let Some(mode) = last_i64(&operands) {
							state.render_mode = TextRenderingMode::from_i64(mode);
						}
					},
					"Ts" => {
						if let Some(v) = last_f32(&operands) {
							state.rise = v;
						}
					},

					// ---- Text positioning ----
					"Td" => {
						if let Some([tx, ty]) = take_f32s::<2>(&operands) {
							text_line_matrix *= Affine2::from_translation(Vec2::new(tx, ty));
							text_matrix = text_line_matrix;
						}
					},
					"TD" => {
						if let Some([tx, ty]) = take_f32s::<2>(&operands) {
							state.leading = -ty;
							text_line_matrix *= Affine2::from_translation(Vec2::new(tx, ty));
							text_matrix = text_line_matrix;
						}
					},
					"Tm" => {
						if let Some([a, b, c, d, e, f]) = take_f32s::<6>(&operands) {
							let m = Affine2::from_cols_array(&[a, b, c, d, e, f]);
							text_matrix = m;
							text_line_matrix = m;
						}
					},
					"T*" => {
						text_line_matrix *= Affine2::from_translation(Vec2::new(0.0, -state.leading));
						text_matrix = text_line_matrix;
					},

					// ---- Text showing ----
					"Tj" => {
						if let Some(bytes) = operands.last().and_then(Object::as_bytes) {
							let mut glyphs = Vec::new();
							show_text_bytes(
								bytes,
								&state,
								&mut text_matrix,
								resources,
								xref,
								depth,
								collect_text,
								font_cache,
								type3_cache,
								&mut glyphs,
								text_runs,
							);
							if !glyphs.is_empty() {
								ops.push(Op::ShowGlyphs {
									glyphs: Arc::from(glyphs),
									mode:   state.render_mode,
								});
							}
						}
					},
					"'" => {
						text_line_matrix *= Affine2::from_translation(Vec2::new(0.0, -state.leading));
						text_matrix = text_line_matrix;
						if let Some(bytes) = operands.last().and_then(Object::as_bytes) {
							let mut glyphs = Vec::new();
							show_text_bytes(
								bytes,
								&state,
								&mut text_matrix,
								resources,
								xref,
								depth,
								collect_text,
								font_cache,
								type3_cache,
								&mut glyphs,
								text_runs,
							);
							if !glyphs.is_empty() {
								ops.push(Op::ShowGlyphs {
									glyphs: Arc::from(glyphs),
									mode:   state.render_mode,
								});
							}
						}
					},
					"\"" => {
						if operands.len() >= 3
							&& let Some(aw) = operands[operands.len() - 3].as_f32()
							&& let Some(ac) = operands[operands.len() - 2].as_f32()
							&& let Some(bytes) = operands[operands.len() - 1].as_bytes()
						{
							state.word_space = aw;
							state.char_space = ac;
							text_line_matrix *= Affine2::from_translation(Vec2::new(0.0, -state.leading));
							text_matrix = text_line_matrix;
							let mut glyphs = Vec::new();
							show_text_bytes(
								bytes,
								&state,
								&mut text_matrix,
								resources,
								xref,
								depth,
								collect_text,
								font_cache,
								type3_cache,
								&mut glyphs,
								text_runs,
							);
							if !glyphs.is_empty() {
								ops.push(Op::ShowGlyphs {
									glyphs: Arc::from(glyphs),
									mode:   state.render_mode,
								});
							}
						}
					},
					"TJ" => {
						if let Some(arr) = operands.last().and_then(Object::as_array) {
							let mut glyphs = Vec::new();
							let is_vertical = state.font.as_ref().is_some_and(|f| f.is_vertical());
							for elem in arr {
								match elem {
									Object::String(bytes) => {
										show_text_bytes(
											bytes,
											&state,
											&mut text_matrix,
											resources,
											xref,
											depth,
											collect_text,
											font_cache,
											type3_cache,
											&mut glyphs,
											text_runs,
										);
									},
									num => {
										if let Some(adj) = num.as_f32() {
											if is_vertical {
												let ty = -adj * 0.001 * state.font_size;
												text_matrix *= Affine2::from_translation(Vec2::new(0.0, ty));
											} else {
												let tx = -adj * 0.001 * state.font_size * state.h_scale;
												text_matrix *= Affine2::from_translation(Vec2::new(tx, 0.0));
											}
										}
									},
								}
							}
							if !glyphs.is_empty() {
								ops.push(Op::ShowGlyphs {
									glyphs: Arc::from(glyphs),
									mode:   state.render_mode,
								});
							}
						}
					},

					// ---- Marked content ----
					"BMC" => {
						if let Some(tag) = last_name(&operands) {
							ops.push(Op::BeginMarkedContent(Arc::from(tag)));
						}
					},
					"BDC" => {
						if operands.len() >= 2
							&& let Some(tag) = operands[operands.len() - 2].as_name()
						{
							ops.push(Op::BeginMarkedContent(Arc::from(tag)));
						}
					},
					"EMC" => {
						ops.push(Op::EndMarkedContent);
					},

					// Type 3 glyph metrics (`d0`, `d1`), compatibility (`BX`/`EX`),
					// marked-content points (`MP`/`DP`), etc.
					_ => {},
				}
				operands.clear();
			},
		}
	}

	// Balance any unclosed `q` saves left by malformed streams.
	for _ in 0..stack.len() {
		ops.push(Op::Restore);
	}
}

#[expect(clippy::too_many_arguments, reason = "path-ending helper")]
fn finish_path(
	path: &mut PathBuilder,
	current_point: &mut Option<Vec2>,
	subpath_start: &mut Option<Vec2>,
	pending_clip: &mut Option<FillRule>,
	close_first: bool,
	fill: Option<FillRule>,
	stroke: bool,
	ops: &mut OperatorList,
) {
	if close_first && !path.segs.is_empty() {
		path.close();
	}
	if let Some(built) = path.finish() {
		if fill.is_some() || stroke {
			ops.push(Op::DrawPath { path: built.clone(), fill, stroke });
		}
		if let Some(rule) = pending_clip.take() {
			ops.push(Op::ClipPath { path: built, rule });
		}
	} else {
		*pending_clip = None;
	}
	path.clear();
	*current_point = None;
	*subpath_start = None;
}

fn resolve_color_space(obj: &Object, resources: Option<&Dict>, xref: &XRef) -> Result<ColorSpace> {
	if let Some(name) = obj.as_name()
		&& let Some(found) = lookup_resource(resources, "ColorSpace", name, xref)
	{
		return ColorSpace::parse(&found, resources, xref);
	}
	ColorSpace::parse(obj, resources, xref)
}

fn resolve_scn_paint(
	operands: &[Object],
	cs: &ColorSpace,
	resources: Option<&Dict>,
	xref: &XRef,
	depth: usize,
	font_cache: &mut FontCache,
	type3_cache: &mut Type3Cache,
) -> Option<PdfPaint> {
	if cs.is_pattern() {
		let pat_name = operands.last()?.as_name()?;
		let pat_obj = lookup_resource(resources, "Pattern", pat_name, xref)?;
		let obj_ref = pat_obj.as_ref();
		let resolved = xref.resolve(&pat_obj).ok()?;

		let base_color = if operands.len() > 1
			&& let Some(base_cs) = cs.pattern_base()
		{
			let comps: Vec<f32> = operands[..operands.len() - 1]
				.iter()
				.filter_map(Object::as_f32)
				.collect();
			if comps.len() >= base_cs.num_components() {
				Some(base_cs.to_rgba(&comps))
			} else {
				None
			}
		} else {
			None
		};

		let pat_dict = resolved.as_dict()?;
		let pat_type = pat_dict.get_i64("PatternType").unwrap_or(1);

		if pat_type == 2 {
			let shading_obj = pat_dict.get("Shading")?;
			let shading = Shading::parse(shading_obj, resources, xref).ok()?;
			return Some(PdfPaint::Shading(Arc::new(shading)));
		}

		// Type 1 tiling pattern.
		let stream = resolved.as_stream()?;
		let bytes = xref.resolve_stream_bytes(stream, obj_ref).ok()?;
		let colored = pat_dict.get_i64("PaintType").unwrap_or(1) == 1;
		let bbox = pat_dict
			.get("BBox")
			.and_then(|o| xref.resolve(o).ok())
			.and_then(|o| object_to_rect(&o))
			.unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0));
		let x_step = pat_dict.get_f32("XStep").unwrap_or(bbox.w).abs().max(1e-4);
		let y_step = pat_dict.get_f32("YStep").unwrap_or(bbox.h).abs().max(1e-4);
		let matrix = pat_dict
			.get("Matrix")
			.and_then(|o| xref.resolve(o).ok())
			.and_then(|o| object_to_matrix(&o))
			.unwrap_or(Affine2::IDENTITY);
		let pat_resources = pat_dict
			.get("Resources")
			.and_then(|o| xref.resolve_dict(o).ok().flatten());

		let mut pat_ops = OperatorList::new();
		let mut ignored_text = Vec::new();
		interpret_inner(
			&bytes,
			pat_resources.as_ref().or(resources),
			xref,
			Affine2::IDENTITY,
			depth + 1,
			false,
			font_cache,
			type3_cache,
			&mut pat_ops,
			&mut ignored_text,
		);

		return Some(PdfPaint::Tiling(Arc::new(TilingPattern {
			colored,
			bbox,
			x_step,
			y_step,
			matrix,
			ops: Arc::new(pat_ops),
			color: if colored { None } else { base_color },
		})));
	}

	let comps: Vec<f32> = operands.iter().filter_map(Object::as_f32).collect();
	if comps.is_empty() {
		return None;
	}
	Some(PdfPaint::Solid(cs.to_rgba(&comps)))
}

#[expect(clippy::too_many_arguments, reason = "ExtGState application needs interpreter context")]
fn apply_ext_gstate(
	name: &str,
	resources: Option<&Dict>,
	xref: &XRef,
	depth: usize,
	state: &mut GraphicsState,
	font_cache: &mut FontCache,
	type3_cache: &mut Type3Cache,
	ops: &mut OperatorList,
) {
	let Some(gs_obj) = lookup_resource(resources, "ExtGState", name, xref) else {
		return;
	};
	let Ok(Some(dict)) = xref.resolve_dict(&gs_obj) else {
		return;
	};

	if let Some(lw) = dict.get_f32("LW") {
		let lw = lw.max(0.0);
		state.line_width = lw;
		ops.push(Op::SetLineWidth(lw));
	}
	if let Some(lc) = dict.get_i64("LC") {
		let cap = match lc {
			1 => LineCap::Round,
			2 => LineCap::Square,
			_ => LineCap::Butt,
		};
		state.line_cap = cap;
		ops.push(Op::SetLineCap(cap));
	}
	if let Some(lj) = dict.get_i64("LJ") {
		let join = match lj {
			1 => LineJoin::Round,
			2 => LineJoin::Bevel,
			_ => LineJoin::Miter,
		};
		state.line_join = join;
		ops.push(Op::SetLineJoin(join));
	}
	if let Some(ml) = dict.get_f32("ML") {
		let ml = ml.max(1.0);
		state.miter_limit = ml;
		ops.push(Op::SetMiterLimit(ml));
	}
	if let Some(d_obj) = dict.get("D")
		&& let Ok(Some(d_arr)) = xref.resolve_array(d_obj)
		&& d_arr.len() >= 2
		&& let Ok(Some(dash_objs)) = xref.resolve_array(&d_arr[0])
		&& let Some(phase) = d_arr[1].as_f32()
	{
		let dashes: Arc<[f32]> = Arc::from(
			dash_objs
				.iter()
				.filter_map(Object::as_f32)
				.map(|v| v.max(0.0))
				.collect::<Vec<_>>(),
		);
		state.dash_array = Arc::clone(&dashes);
		state.dash_phase = phase;
		ops.push(Op::SetDash { array: dashes, phase });
	}
	if let Some(ri) = dict.get_name("RI") {
		state.intent = RenderingIntent::from_name(ri);
	}
	if let Some(fl) = dict.get_f32("FL") {
		state.flatness = fl.clamp(0.0, 100.0);
	}
	if let Some(ca_stroke) = dict.get_f32("CA") {
		let a = ca_stroke.clamp(0.0, 1.0);
		state.stroke_alpha = a;
		ops.push(Op::SetStrokeAlpha(a));
	}
	if let Some(ca_fill) = dict.get_f32("ca") {
		let a = ca_fill.clamp(0.0, 1.0);
		state.fill_alpha = a;
		ops.push(Op::SetFillAlpha(a));
	}
	if let Some(bm_obj) = dict.get("BM")
		&& let Ok(resolved) = xref.resolve(bm_obj)
	{
		let mode = match resolved.as_ref() {
			Object::Name(n) => Some(PdfBlendMode::from_name(n)),
			Object::Array(arr) => arr
				.iter()
				.find_map(|o| o.as_name().map(PdfBlendMode::from_name)),
			_ => None,
		};
		if let Some(m) = mode {
			state.blend_mode = m;
			ops.push(Op::SetBlendMode(m));
		}
	}
	if let Some(font_obj) = dict.get("Font")
		&& let Ok(Some(font_arr)) = xref.resolve_array(font_obj)
		&& font_arr.len() >= 2
		&& let Some(size) = font_arr[1].as_f32()
	{
		let f_ref = font_arr[0].as_ref();
		if let Ok(Some(f_dict)) = xref.resolve_dict(&font_arr[0]) {
			let font = load_font_cached(f_ref, &f_dict, 0, "", xref, font_cache);
			state.font_size = size;
			if let Some(f) = font {
				state.font_name = Arc::from(f.name());
				state.font = Some(f);
			}
		}
	}
	if let Some(smask_obj) = dict.get("SMask")
		&& let Ok(resolved) = xref.resolve(smask_obj)
	{
		match resolved.as_ref() {
			Object::Name(n) if n.as_ref() == "None" => {
				ops.push(Op::SetSoftMask(None));
			},
			Object::Dict(sm_dict) => {
				if let Some(sm) =
					compile_soft_mask(sm_dict, resources, xref, depth, font_cache, type3_cache)
				{
					ops.push(Op::SetSoftMask(Some(Arc::new(sm))));
				}
			},
			_ => {},
		}
	}
}

fn compile_soft_mask(
	sm_dict: &Dict,
	resources: Option<&Dict>,
	xref: &XRef,
	depth: usize,
	font_cache: &mut FontCache,
	type3_cache: &mut Type3Cache,
) -> Option<SoftMask> {
	let luminosity = sm_dict.get_name("S") == Some("Luminosity");
	let g_obj = sm_dict.get("G")?;
	let g_ref = g_obj.as_ref();
	let g_resolved = xref.resolve(g_obj).ok()?;
	let stream = g_resolved.as_stream()?;
	let bytes = xref.resolve_stream_bytes(stream, g_ref).ok()?;

	let bbox = stream
		.dict
		.get("BBox")
		.and_then(|o| xref.resolve(o).ok())
		.and_then(|o| object_to_rect(&o))
		.unwrap_or(Rect::ZERO);
	let form_resources = stream
		.dict
		.get("Resources")
		.and_then(|o| xref.resolve_dict(o).ok().flatten());
	let backdrop = sm_dict
		.get("BC")
		.and_then(|o| xref.resolve_array(o).ok().flatten())
		.and_then(|arr| match arr.len() {
			1 => {
				let g = arr[0].as_f32()?.clamp(0.0, 1.0);
				Some(Rgba::new(g, g, g, 1.0))
			},
			3 => Some(Rgba::new(
				arr[0].as_f32()?.clamp(0.0, 1.0),
				arr[1].as_f32()?.clamp(0.0, 1.0),
				arr[2].as_f32()?.clamp(0.0, 1.0),
				1.0,
			)),
			_ => None,
		});

	let mut mask_ops = OperatorList::new();
	let mut ignored_text = Vec::new();
	interpret_inner(
		&bytes,
		form_resources.as_ref().or(resources),
		xref,
		Affine2::IDENTITY,
		depth + 1,
		false,
		font_cache,
		type3_cache,
		&mut mask_ops,
		&mut ignored_text,
	);

	Some(SoftMask { luminosity, bbox, backdrop, ops: Arc::new(mask_ops) })
}

#[expect(clippy::too_many_arguments, reason = "XObject execution carries interpreter state")]
fn execute_xobject(
	name: &str,
	resources: Option<&Dict>,
	xref: &XRef,
	ctm: Affine2,
	depth: usize,
	collect_text: bool,
	font_cache: &mut FontCache,
	type3_cache: &mut Type3Cache,
	ops: &mut OperatorList,
	text_runs: &mut Vec<RawTextRun>,
) {
	let Some(xobj_entry) = lookup_resource(resources, "XObject", name, xref) else {
		return;
	};
	let obj_ref = xobj_entry.as_ref();
	let Ok(resolved) = xref.resolve(&xobj_entry) else {
		return;
	};
	let Some(stream) = resolved.as_stream() else {
		return;
	};

	match stream.dict.get_name("Subtype") {
		Some("Image") => {
			if let Ok(img) = decode_image_xobject(stream, obj_ref, resources, xref, None) {
				ops.push(Op::Image(Arc::new(img)));
			}
		},
		Some("Form") => {
			if depth >= MAX_RECURSION_DEPTH {
				return;
			}
			let Ok(bytes) = xref.resolve_stream_bytes(stream, obj_ref) else {
				return;
			};
			let matrix = stream
				.dict
				.get("Matrix")
				.and_then(|o| xref.resolve(o).ok())
				.and_then(|o| object_to_matrix(&o))
				.unwrap_or(Affine2::IDENTITY);
			let bbox = stream
				.dict
				.get("BBox")
				.and_then(|o| xref.resolve(o).ok())
				.and_then(|o| object_to_rect(&o));
			let form_resources = stream
				.dict
				.get("Resources")
				.and_then(|o| xref.resolve_dict(o).ok().flatten());

			let (isolated, knockout) = stream
				.dict
				.get("Group")
				.and_then(|o| xref.resolve_dict(o).ok().flatten())
				.map_or((false, false), |g| {
					(g.get_bool("I").unwrap_or(false), g.get_bool("K").unwrap_or(false))
				});

			ops.push(Op::BeginGroup { bbox, matrix, isolated, knockout });
			let child_ctm = ctm * matrix;
			interpret_inner(
				&bytes,
				form_resources.as_ref().or(resources),
				xref,
				child_ctm,
				depth + 1,
				collect_text,
				font_cache,
				type3_cache,
				ops,
				text_runs,
			);
			ops.push(Op::EndGroup);
		},
		_ => {},
	}
}

fn resolve_font(
	name: &str,
	scope_id: usize,
	resources: Option<&Dict>,
	xref: &XRef,
	font_cache: &mut FontCache,
) -> Option<Arc<PdfFont>> {
	let font_entry = lookup_resource(resources, "Font", name, xref)?;
	let obj_ref = font_entry.as_ref();
	if let Some(r) = obj_ref
		&& let Some(cached) = font_cache.by_key.get(&FontCacheKey::Ref(r))
	{
		return Some(Arc::clone(cached));
	}
	let name_key = FontCacheKey::Named(scope_id, Arc::from(name));
	if let Some(cached) = font_cache.by_key.get(&name_key) {
		return Some(Arc::clone(cached));
	}
	let font_dict = xref.resolve_dict(&font_entry).ok()??;
	load_font_cached(obj_ref, &font_dict, scope_id, name, xref, font_cache)
}

fn load_font_cached(
	obj_ref: Option<ObjRef>,
	font_dict: &Dict,
	scope_id: usize,
	name: &str,
	xref: &XRef,
	font_cache: &mut FontCache,
) -> Option<Arc<PdfFont>> {
	if let Some(r) = obj_ref
		&& let Some(cached) = font_cache.by_key.get(&FontCacheKey::Ref(r))
	{
		return Some(Arc::clone(cached));
	}
	let parsed = PdfFont::parse(font_dict, xref).ok()?;
	if let Some(r) = obj_ref {
		font_cache
			.by_key
			.insert(FontCacheKey::Ref(r), Arc::clone(&parsed));
	}
	if !name.is_empty() {
		font_cache
			.by_key
			.insert(FontCacheKey::Named(scope_id, Arc::from(name)), Arc::clone(&parsed));
	}
	Some(parsed)
}

#[expect(
	clippy::too_many_arguments,
	reason = "text rendering updates text_matrix and emits glyphs/runs"
)]
fn show_text_bytes(
	bytes: &[u8],
	state: &GraphicsState,
	text_matrix: &mut Affine2,
	resources: Option<&Dict>,
	xref: &XRef,
	depth: usize,
	collect_text: bool,
	font_cache: &mut FontCache,
	type3_cache: &mut Type3Cache,
	glyphs_out: &mut Vec<PositionedGlyph>,
	text_runs: &mut Vec<RawTextRun>,
) {
	let decoded: Vec<DecodedChar> = match &state.font {
		Some(font) => font.decode_string(bytes),
		None => bytes
			.iter()
			.map(|&b| DecodedChar {
				code:     u32::from(b),
				unicode:  (b as char).to_string(),
				width_em: 0.5,
				glyph_id: 0,
				is_space: b == b' ',
			})
			.collect(),
	};

	if decoded.is_empty() {
		return;
	}

	let is_vertical = state.font.as_ref().is_some_and(|f| f.is_vertical());
	let is_type3 = state.font.as_ref().is_some_and(|f| f.is_type3());
	let fallback = state
		.font
		.as_ref()
		.map_or_else(FallbackFont::default, |f| f.fallback());

	let (ascent, descent) = match &state.font {
		Some(f) => normalize_ascent_descent(f.ascent(), f.descent()),
		None => (0.85, -0.2),
	};

	let glyph_local = Affine2::from_cols_array(&[
		state.font_size * state.h_scale,
		0.0,
		0.0,
		state.font_size,
		0.0,
		state.rise,
	]);

	let start_trm = state.ctm * (*text_matrix * glyph_local);
	let baseline_start = start_trm.transform_point2(Vec2::ZERO);
	let mut run_chars: Vec<TextChar> = Vec::new();

	for ch in decoded {
		let trm = *text_matrix * glyph_local;
		let ws = if ch.is_space { state.word_space } else { 0.0 };
		let advance = if is_vertical {
			ch.width_em * state.font_size + state.char_space + ws
		} else {
			(ch.width_em * state.font_size + state.char_space + ws) * state.h_scale
		};

		let (glyph_transform, outline, type3_ops) = if is_type3 && let Some(font) = &state.font {
			let proc_ops =
				compile_type3_glyph(font, ch.code, resources, xref, depth, font_cache, type3_cache);
			(trm * font.font_matrix(), None, proc_ops)
		} else {
			let outline = state
				.font
				.as_ref()
				.and_then(|f| f.glyph_outline(ch.code, ch.glyph_id));
			(trm, outline, None)
		};

		glyphs_out.push(PositionedGlyph {
			code: ch.code,
			unicode: ch.unicode.clone(),
			glyph_id: ch.glyph_id,
			advance,
			transform: glyph_transform,
			outline,
			type3_ops,
			fallback,
			font_size: state.font_size,
		});

		if collect_text && !ch.unicode.is_empty() {
			let page_trm = state.ctm * trm;
			let char_count = ch.unicode.chars().count().max(1);
			let w_em = ch.width_em.max(0.01);
			let step = w_em / char_count as f32;
			let h_em = (ascent - descent).max(0.1);
			for (idx, uc) in ch.unicode.chars().enumerate() {
				let local_rect = Rect::new(idx as f32 * step, descent, step, h_em);
				let rect = local_rect.transform(&page_trm);
				run_chars.push(TextChar { ch: uc, rect });
			}
		}

		if is_vertical {
			*text_matrix *= Affine2::from_translation(Vec2::new(0.0, -advance));
		} else {
			*text_matrix *= Affine2::from_translation(Vec2::new(advance, 0.0));
		}
	}

	if collect_text && !run_chars.is_empty() {
		let end_trm = state.ctm * (*text_matrix * glyph_local);
		let baseline_end = end_trm.transform_point2(Vec2::ZERO);
		let axis_vec = start_trm.transform_vector2(Vec2::new(1.0, 0.0));
		let axis_len = axis_vec.length();
		let baseline_dir = if axis_len > 1e-6 {
			axis_vec / axis_len
		} else {
			Vec2::new(1.0, 0.0)
		};
		let font_size = start_trm
			.transform_vector2(Vec2::new(0.0, 1.0))
			.length()
			.max(axis_len)
			.max(1.0);

		text_runs.push(RawTextRun {
			font_name: Arc::clone(&state.font_name),
			is_vertical,
			font_size,
			transform: start_trm,
			baseline_start,
			baseline_end,
			baseline_dir,
			chars: run_chars,
		});
	}
}

fn compile_type3_glyph(
	font: &Arc<PdfFont>,
	code: u32,
	parent_resources: Option<&Dict>,
	xref: &XRef,
	depth: usize,
	font_cache: &mut FontCache,
	type3_cache: &mut Type3Cache,
) -> Option<Arc<OperatorList>> {
	if depth >= MAX_RECURSION_DEPTH {
		return None;
	}
	let key = (Arc::as_ptr(font) as usize, code);
	if let Some(cached) = type3_cache.by_glyph.get(&key) {
		return Some(Arc::clone(cached));
	}
	let proc_stream: &Stream = font.type3_char_proc(code)?;
	let bytes = xref.resolve_stream_bytes(proc_stream, None).ok()?;
	let mut ops = OperatorList::new();
	let mut ignored_text = Vec::new();
	interpret_inner(
		&bytes,
		font.type3_resources().or(parent_resources),
		xref,
		Affine2::IDENTITY,
		depth + 1,
		false,
		font_cache,
		type3_cache,
		&mut ops,
		&mut ignored_text,
	);
	let arc = Arc::new(ops);
	type3_cache.by_glyph.insert(key, Arc::clone(&arc));
	Some(arc)
}

fn normalize_ascent_descent(ascent: f32, descent: f32) -> (f32, f32) {
	let (mut a, mut d) = (ascent, descent);
	if a.abs() > 4.0 || d.abs() > 4.0 {
		a *= 0.001;
		d *= 0.001;
	}
	if !a.is_finite() || !d.is_finite() || a <= d {
		return (0.85, -0.2);
	}
	(a, d)
}

fn lookup_resource(
	resources: Option<&Dict>,
	category: &str,
	name: &str,
	xref: &XRef,
) -> Option<Object> {
	let res = resources?;
	let cat_obj = res.get(category)?;
	let cat_dict = xref.resolve_dict(cat_obj).ok()??;
	cat_dict.get(name).cloned()
}

fn last_f32(operands: &[Object]) -> Option<f32> {
	operands.last()?.as_f32()
}

fn last_i64(operands: &[Object]) -> Option<i64> {
	operands
		.last()?
		.as_i64()
		.or_else(|| operands.last()?.as_f32().map(|v| v as i64))
}

fn last_name(operands: &[Object]) -> Option<&str> {
	operands.last()?.as_name()
}

fn take_f32s<const N: usize>(operands: &[Object]) -> Option<[f32; N]> {
	if operands.len() < N {
		return None;
	}
	let start = operands.len() - N;
	let mut out = [0.0f32; N];
	for (i, obj) in operands[start..].iter().enumerate() {
		out[i] = obj.as_f32()?;
	}
	Some(out)
}
