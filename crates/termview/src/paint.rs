//! The grid painter: draws every visible row of a [`Frame`] straight into
//! the scene — cell backgrounds, then glyphs placed on the column grid,
//! then underlines and strikes — with no element per row or run.
//!
//! Shaping is cached per row and dropped when the row's runs or the cell
//! metrics change; the theme's colours are read from the element's custom
//! properties on each paint so theme switches need no redraw from the grid.

use std::{cell::RefCell, rc::Rc};

use stencil_term::{Attrs, Palette, Run, Underline};
use stencil_ui::{
	PaintCx, Painter, gfx,
	style::{font_smoothing, text_style},
	text::{self, GlyphMask, InlineItem, LineHeight, Paragraph, ParagraphStyle, WhiteSpace},
};

use crate::{
	Metrics,
	look::{Inks, Look, char_cols, look},
};

/// Opacity of dim (SGR 2) text.
const DIM: f32 = 0.58;
/// Corner radius of search mark fills (px).
const MARK_RADIUS: f32 = 2.0;

/// What the painter draws, shared between the [`crate::Grid`] (which
/// updates it) and its painter.
#[derive(Default)]
pub struct Frame {
	/// The visible rows, top to bottom.
	pub rows:        Vec<Row>,
	/// The cell; nothing paints before it is measured.
	pub metrics:     Option<Metrics>,
	/// Resolves 256-colour entries.
	pub palette:     Palette,
	/// Bold ANSI 0–7 text uses the bright colours.
	pub bold_bright: bool,
	/// Blinking (SGR 5) text is in its hidden phase.
	pub blink_off:   bool,
}

/// One visible row.
#[derive(Default)]
pub struct Row {
	/// The runs it shows (`None`: never drawn).
	pub runs:   Option<Vec<Run>>,
	/// The runs shaped at the current metrics (one paragraph per run).
	shaped: Option<Vec<Paragraph>>,
}

impl Row {
	/// Shows `runs`, dropping the shaping; false when they are unchanged.
	pub fn set(&mut self, runs: Vec<Run>) -> bool {
		if self.runs.as_ref() == Some(&runs) {
			return false;
		}
		self.runs = Some(runs);
		self.shaped = None;
		true
	}
}

impl Frame {
	/// Forgets every row's runs and shaping (new metrics or colours).
	pub fn invalidate(&mut self) {
		for row in &mut self.rows {
			*row = Row::default();
		}
	}
}

/// A painter drawing `frame`.
pub fn painter(frame: Rc<RefCell<Frame>>) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| paint(&mut frame.borrow_mut(), cx))
}

/// Paints `frame` into the content box of `cx`.
fn paint(frame: &mut Frame, cx: &mut PaintCx<'_>) {
	let Some(m) = frame.metrics else {
		return;
	};
	let inks = Inks::of(cx.style);
	let mut base = text_style(cx.style);
	base.size = f32::from(m.font);
	base.line_height = LineHeight::Px(m.h);
	base.letter_spacing = 0.0;
	let smoothing = font_smoothing(cx.style);
	let (ox, oy) = (cx.content.x, cx.content.y);
	let scale = cx.scale;
	let snap = |v: f32| (v * scale).round() / scale;
	let para = ParagraphStyle { white_space: WhiteSpace::Pre, ..ParagraphStyle::default() };
	let Frame { rows, palette, bold_bright, blink_off, .. } = frame;
	let mut glyphs = Vec::new();
	for (r, row) in rows.iter_mut().enumerate() {
		let Some(runs) = &row.runs else {
			continue;
		};
		#[expect(clippy::cast_precision_loss, reason = "row index of a visible grid")]
		let top = oy + r as f32 * m.h;
		let looks: Vec<Look> = runs.iter().map(|run| look(run, palette, *bold_bright)).collect();
		for (run, look) in runs.iter().zip(&looks) {
			let Some(back) = look.back else {
				continue;
			};
			let rect =
				gfx::Rect::new(ox + f32::from(run.col) * m.w, top, f32::from(run.cols) * m.w, m.h);
			let radii = match back {
				crate::look::Back::Mark(_) => gfx::Radii::all(MARK_RADIUS),
				_ => gfx::Radii::ZERO,
			};
			cx.scene.fill(rect, radii, &gfx::Paint::Solid(inks.back(back)));
		}
		let shaped = row.shaped.get_or_insert_with(|| {
			runs
				.iter()
				.zip(&looks)
				.map(|(run, look)| {
					let mut style = base.clone();
					if look.attrs.contains(Attrs::BOLD) {
						style.weight = 700.0;
					}
					style.italic = look.attrs.contains(Attrs::ITALIC);
					let item = InlineItem::Text { text: run.text.clone(), style, span: 0 };
					text::layout(cx.fonts, &[item], None, &para)
				})
				.collect()
		});
		for ((run, look), para) in runs.iter().zip(&looks).zip(shaped.iter()) {
			let Some(line) = para.lines.first() else {
				continue;
			};
			let left = ox + f32::from(run.col) * m.w;
			let baseline = snap(top + line.baseline);
			let mut fg = inks.tone(look.fg);
			if look.attrs.contains(Attrs::DIM) {
				fg = fg.with_alpha(DIM);
			}
			let hidden = look.attrs.contains(Attrs::HIDDEN)
				|| (*blink_off && look.attrs.contains(Attrs::BLINK));
			if !hidden {
				let mask = GlyphMask::new(smoothing, rgb8(fg));
				// Uniform-width runs pin each character to its column so
				// fallback and wide glyphs never drift off the grid.
				let pitch = char_cols(run).map(|w| f32::from(w) * m.w);
				let starts: Vec<usize> = run.text.char_indices().map(|(i, _)| i).collect();
				glyphs.clear();
				// The cluster being placed and its first glyph's shaped x.
				let mut cluster = (u32::MAX, 0.0);
				for grun in &line.runs {
					for g in &grun.glyphs {
						if g.cluster != cluster.0 {
							cluster = (g.cluster, g.x);
						}
						let x = match pitch {
							Some(p) => {
								let ch = starts.partition_point(|&s| s < g.cluster as usize);
								#[expect(clippy::cast_precision_loss, reason = "column in a visible row")]
								let cell = ch as f32 * p;
								let inset = g.x - cluster.1;
								left + cell + inset
							},
							None => left + g.x,
						};
						let (key, pen) = para.glyph_key(cx.fonts, grun, g, mask, scale, x * scale);
						glyphs.push(gfx::GlyphInstance {
							key: gfx::GlyphKey(key.0),
							x:   pen / scale,
							y:   snap(baseline + g.y),
						});
					}
				}
				cx.scene.glyphs(&glyphs, &gfx::Paint::Solid(fg));
			}
			let strike = look.attrs.contains(Attrs::STRIKE);
			if look.underline == Underline::None && !strike {
				continue;
			}
			let mut style = base.clone();
			style.weight = if look.attrs.contains(Attrs::BOLD) { 700.0 } else { base.weight };
			let metrics = cx.fonts.metrics(&style);
			let t = snap(metrics.underline_thickness.max(1.0 / scale)).max(1.0 / scale);
			let width = f32::from(run.cols) * m.w;
			if strike && !hidden {
				let y = snap(baseline - metrics.x_height * 0.5 - t * 0.5);
				cx.scene.fill(gfx::Rect::new(left, y, width, t), gfx::Radii::ZERO, &gfx::Paint::Solid(fg));
			}
			let color = look.ul_color.map_or(fg, |tone| inks.tone(tone));
			let y = snap(baseline + metrics.underline_offset);
			underline(cx, look.underline, left, y, width, t, color);
		}
	}
}

/// Draws an underline of `style` across `width` px from (`x`, `y`), `t` px
/// thick.
fn underline(
	cx: &mut PaintCx<'_>,
	style: Underline,
	x: f32,
	y: f32,
	width: f32,
	t: f32,
	color: gfx::Color,
) {
	let paint = gfx::Paint::Solid(color);
	let line = [[x, y + t * 0.5], [x + width, y + t * 0.5]];
	match style {
		Underline::None => {},
		Underline::Straight => cx.scene.fill(gfx::Rect::new(x, y, width, t), gfx::Radii::ZERO, &paint),
		Underline::Double => {
			cx.scene.fill(gfx::Rect::new(x, y, width, t), gfx::Radii::ZERO, &paint);
			cx.scene.fill(gfx::Rect::new(x, y + 2.0 * t, width, t), gfx::Radii::ZERO, &paint);
		},
		Underline::Curly => {
			let amp = 1.5 * t;
			let step = 2.0 * amp;
			#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "a row's width in steps")]
			let n = (width / step).ceil().max(1.0) as usize;
			#[expect(clippy::cast_precision_loss, reason = "a row's width in steps")]
			let points: Vec<[f32; 2]> = (0..=n)
				.map(|i| {
					let px = (x + i as f32 * step).min(x + width);
					let py = if i % 2 == 0 { y } else { y + 2.0 * amp };
					[px, py]
				})
				.collect();
			cx.scene.stroke(&points, t, &paint, None, false);
		},
		Underline::Dotted => {
			let dash = gfx::Dash { pattern: vec![t, t], offset: 0.0 };
			cx.scene.stroke(&line, t, &paint, Some(dash), false);
		},
		Underline::Dashed => {
			let dash = gfx::Dash { pattern: vec![3.0 * t, 2.0 * t], offset: 0.0 };
			cx.scene.stroke(&line, t, &paint, Some(dash), false);
		},
	}
}

/// `c`'s channels as bytes (the glyph mask's luminance input).
fn rgb8(c: gfx::Color) -> [u8; 3] {
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0..=255")]
	[c.r, c.g, c.b].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}
