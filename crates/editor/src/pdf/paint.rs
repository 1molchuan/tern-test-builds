//! The PDF stage painter ([`PdfStagePainted`]): draws the continuous vertical
//! stack of PDF pages with viewport culling, retained GPU fragments per page,
//! subtle page card elevation shadows, loading paper placeholders, search match
//! highlights, text selection rectangles, and accessible text for screen
//! readers.

use std::{cell::RefCell, hash::Hasher as _, rc::Rc, sync::Arc};

use stencil_color::Rgba;
use stencil_math::{Mat4, Rect, Size, Vec2, Vec4};
use stencil_pdf::{PageViewport, TextContent, ViewportParams};
use stencil_pdf_gfx::PdfDrawing;
use stencil_ui::{
	AccessibleText, Document, NodeId, PaintCx, Painted, VarColor,
	gfx::{self, Layer, Radii, Shadow},
};

/// Corner radius of each rendered PDF paper card (CSS px).
const PAGE_RADIUS: f32 = 2.0;
/// Extra culling margin around each page for its drop shadow (CSS px).
const SHADOW_MARGIN: f32 = 18.0;
/// Maximum number of characters exported to assistive technologies per frame.
const MAX_A11Y_CHARS: usize = 32_768;

/// One page slot in the continuous stack.
pub struct PageSlot {
	/// Page rectangle in `.ed-pdf-canvas` local CSS px.
	pub rect:             Rect,
	/// Page view box in PDF points (unrotated).
	pub view_box:         Rect,
	/// Page intrinsic `/Rotate` in degrees (`0`, `90`, `180`, `270`).
	pub intrinsic_rotate: i32,
	/// Unrotated visual size in PDF points (after intrinsic `/Rotate`).
	pub base_size:        Size,
	/// Cached GPU drawing, when rendered.
	pub drawing:          Option<Arc<PdfDrawing>>,
	/// Bumped whenever `drawing` changes for this page.
	pub drawing_gen:      u64,
	/// Extracted text content for accessible text, selection, and search.
	pub text:             Option<Arc<TextContent>>,
}

impl PageSlot {
	/// Builds the [`PageViewport`] mapping PDF page space to `.ed-pdf-canvas`
	/// local CSS px for `scale` and `user_rotation`.
	pub fn viewport(&self, scale: f32, user_rotation: i32) -> PageViewport {
		PageViewport::new(self.view_box, self.intrinsic_rotate, ViewportParams {
			scale,
			rotation: user_rotation,
			offset_x: self.rect.x,
			offset_y: self.rect.y,
			dont_flip: false,
		})
	}
}

/// One highlight rectangle on a specific page in canvas local coordinates.
#[derive(Clone, Copy, Debug)]
pub struct PageHighlight {
	/// 0-based page index.
	pub page:    usize,
	/// Highlight rectangle in `.ed-pdf-canvas` local coordinates.
	pub rect:    Rect,
	/// Whether this is the active (current) search match.
	pub current: bool,
}

/// State shared between [`super::PdfView`] and [`PdfStagePainted`].
#[derive(Default)]
pub struct PdfScene {
	/// Unique id of the currently loaded document (folds into retained fragment
	/// versions).
	pub doc_id:          u64,
	/// Current zoom scale factor (CSS px per PDF point).
	pub scale:           f32,
	/// Additional clockwise rotation in degrees (`0`, `90`, `180`, `270`).
	pub rotation:        i32,
	/// Pages in document order.
	pub pages:           Vec<PageSlot>,
	/// Text selection rectangles in canvas local coordinates.
	pub selection_rects: Vec<PageHighlight>,
	/// Search match highlight rectangles in canvas local coordinates.
	pub match_rects:     Vec<PageHighlight>,
	/// Opacity multiplier for search highlights (`0.0..=1.0`, for fade-out).
	pub find_alpha:      f32,
	/// Current 0-based page index (for accessible text prioritization).
	pub current_page:    usize,
	/// Generation counter for [`Painted::accessible_generation`].
	pub a11y_gen:        u64,
}

/// Shared handle to the stage scene.
pub type Shared = Rc<RefCell<PdfScene>>;

/// Painted content of `.ed-pdf-canvas`, rendering the visible PDF pages.
pub struct PdfStagePainted {
	/// Shared scene state updated by [`super::PdfView`].
	scene:  Shared,
	/// Cached CSS token colors:
	/// `[paper_bg, page_border, page_shadow, selection, hit, hit_current]`.
	tokens: [VarColor; 6],
}

impl PdfStagePainted {
	/// Creates a stage painter backed by `scene`.
	pub fn new(scene: &Shared) -> Self {
		Self { scene: Rc::clone(scene), tokens: Default::default() }
	}
}

impl Painted for PdfStagePainted {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let scene = self.scene.borrow();
		if scene.pages.is_empty() {
			return;
		}

		let [paper_tok, border_tok, shadow_tok, sel_tok, hit_tok, cur_tok] = &mut self.tokens;
		let read_color = |tok: &mut VarColor, name: &str, fallback: Rgba| {
			tok.sync(cx.style, name);
			tok.get(fallback)
		};

		let paper_bg = read_color(paper_tok, "--ed-pdf-page-bg", Rgba::WHITE);
		let border_color =
			read_color(border_tok, "--ed-pdf-page-border", Rgba::new(0.0, 0.0, 0.0, 0.10));
		let shadow_color =
			read_color(shadow_tok, "--ed-pdf-page-shadow", Rgba::new(0.0, 0.0, 0.0, 0.14));
		let sel_color = read_color(sel_tok, "--ed-pdf-sel", Rgba::new(0.16, 0.48, 0.96, 0.28));
		let hit_color = read_color(hit_tok, "--ed-pdf-hit", Rgba::new(0.96, 0.72, 0.10, 0.34));
		let cur_color = read_color(cur_tok, "--ed-pdf-hit-cur", Rgba::new(0.98, 0.56, 0.06, 0.56));

		let origin = cx.content.origin();
		let radii = Radii::all(PAGE_RADIUS);
		let shadow = Shadow {
			offset: Vec2::new(0.0, 2.0),
			blur:   10.0,
			spread: 0.0,
			color:  shadow_color,
			inset:  false,
		};

		let show_matches = scene.find_alpha > 0.0 && !scene.match_rects.is_empty();
		let has_selection = !scene.selection_rects.is_empty();

		for (page_idx, page) in scene.pages.iter().enumerate() {
			let rect = page.rect.translate(origin.x, origin.y);
			let cull = Rect::new(
				rect.x - SHADOW_MARGIN,
				rect.y - SHADOW_MARGIN,
				rect.w + SHADOW_MARGIN * 2.0,
				rect.h + SHADOW_MARGIN * 2.0,
			);
			if !cx.in_view(cull) || !rect.intersects(&cx.content) {
				continue;
			}

			// Elevation shadow behind the paper card.
			cx.scene.shadow(rect, radii, &shadow);

			if let Some(drawing) = &page.drawing {
				let key = (page_idx as u64).wrapping_add(1);
				let mut h = stencil_hash::hasher();
				h.write_u64(scene.doc_id);
				h.write_u64(page.drawing_gen);
				h.write_i32(scene.rotation);
				h.write_u32(scene.scale.to_bits());
				let version = h.finish();

				let drawing = Arc::clone(drawing);
				let page_local = page.rect;
				let base_size = page.base_size;
				let scale = scene.scale;
				let rotation = scene.rotation;

				cx.retained(key, version, rect, |rcx| {
					let local = page_local.translate(rcx.content.x, rcx.content.y);
					rcx.scene.push_clip(local, radii);
					if rotation == 0 {
						drawing.draw(rcx.scene, local);
					} else {
						let unrot_w = base_size.w * scale;
						let unrot_h = base_size.h * scale;
						let unrot_rect = Rect::new(0.0, 0.0, unrot_w, unrot_h);
						let mut layer = Layer::new(unrot_rect);
						layer.transform = rotation_transform(rotation, local);
						rcx.scene.push_layer(layer);
						drawing.draw(rcx.scene, unrot_rect);
						rcx.scene.pop_layer();
					}
					rcx.scene.pop_clip();
				});
			} else {
				// Loading placeholder paper card.
				cx.scene.fill(rect, radii, &gfx::Paint::Solid(paper_bg));
			}

			// Subtle hairline border around the page card.
			cx.scene
				.ring(rect, radii, 1.0, &gfx::Paint::Solid(border_color));

			// Search match highlights on this page.
			if show_matches {
				let alpha = scene.find_alpha;
				let hit_paint = gfx::Paint::Solid(hit_color.with_alpha(hit_color.a() * alpha));
				let cur_paint = gfx::Paint::Solid(cur_color.with_alpha(cur_color.a() * alpha));
				for hl in &scene.match_rects {
					if hl.page != page_idx {
						continue;
					}
					let r = hl.rect.translate(origin.x, origin.y);
					let paint = if hl.current { &cur_paint } else { &hit_paint };
					cx.scene.fill(r, Radii::all(2.0), paint);
				}
			}

			// Text selection rectangles on this page.
			if has_selection {
				let sel_paint = gfx::Paint::Solid(sel_color);
				for hl in &scene.selection_rects {
					if hl.page != page_idx {
						continue;
					}
					let r = hl.rect.translate(origin.x, origin.y);
					cx.scene.fill(r, Radii::all(1.5), &sel_paint);
				}
			}
		}
	}

	fn accessible_generation(&self) -> Option<u64> {
		let scene = self.scene.borrow();
		if scene.pages.is_empty() {
			None
		} else {
			Some(scene.a11y_gen)
		}
	}

	fn accessible_text(&self, _doc: &Document, _node: NodeId) -> AccessibleText {
		let scene = self.scene.borrow();
		if scene.pages.is_empty() {
			return AccessibleText::default();
		}

		// Expose the current page (and immediate neighbors if loaded) so screen
		// readers can read the visible document without overwhelming AccessKit.
		let start = scene.current_page.saturating_sub(1);
		let end = (scene.current_page + 2).min(scene.pages.len());

		let mut text = String::new();
		let mut line_rects = Vec::new();
		let mut cur_line_rect: Option<Rect> = None;

		for page in &scene.pages[start..end] {
			let Some(tc) = &page.text else {
				continue;
			};
			let vp = page.viewport(scene.scale, scene.rotation);
			for (i, item) in tc.items.iter().enumerate() {
				if text.len() + item.str.len() + 2 > MAX_A11Y_CHARS {
					break;
				}
				text.push_str(&item.str);
				let r = vp.convert_to_viewport_rect(item.bbox);
				cur_line_rect = Some(match cur_line_rect {
					Some(prev) => prev.union(&r),
					None => r,
				});
				if item.has_eol || i + 1 == tc.items.len() {
					line_rects.push(cur_line_rect.take().unwrap_or(page.rect));
					text.push('\n');
				}
			}
		}
		if text.ends_with('\n') {
			text.pop();
		}

		AccessibleText { text, start_line: start, selection: (0, 0), line_rects }
	}
}

/// Builds an exact axis-aligned 90°/180°/270° clockwise rotation transform
/// mapping `[0..unrot_w, 0..unrot_h]` onto `local` in y-down screen
/// coordinates.
fn rotation_transform(rotation: i32, local: Rect) -> Mat4 {
	match rotation.rem_euclid(360) {
		90 => Mat4::from_cols(
			Vec4::new(0.0, 1.0, 0.0, 0.0),
			Vec4::new(-1.0, 0.0, 0.0, 0.0),
			Vec4::Z,
			Vec4::new(local.x + local.w, local.y, 0.0, 1.0),
		),
		180 => Mat4::from_cols(
			Vec4::new(-1.0, 0.0, 0.0, 0.0),
			Vec4::new(0.0, -1.0, 0.0, 0.0),
			Vec4::Z,
			Vec4::new(local.x + local.w, local.y + local.h, 0.0, 1.0),
		),
		270 => Mat4::from_cols(
			Vec4::new(0.0, -1.0, 0.0, 0.0),
			Vec4::new(1.0, 0.0, 0.0, 0.0),
			Vec4::Z,
			Vec4::new(local.x, local.y + local.h, 0.0, 1.0),
		),
		_ => Mat4::from_cols(Vec4::X, Vec4::Y, Vec4::Z, Vec4::new(local.x, local.y, 0.0, 1.0)),
	}
}
