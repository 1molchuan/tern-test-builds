//! The grid painter: draws every visible row of a [`Frame`] straight into
//! the scene — cell backgrounds, then glyphs placed on the column grid,
//! then underlines and strikes — with no element per row or run.
//!
//! Shaping is cached per row and dropped when the row's runs or the cell
//! metrics change; the theme's colors are read from the element's custom
//! properties on each paint so theme switches need no redraw from the grid.
//! With `--tv-contrast` set, text colors too faint for their cell's
//! background are corrected ([`crate::contrast`], cached per pair); with
//! `--tv-sel-a`/`--tv-sel-b` the selection takes the wash's color at its
//! height in the window.

use std::{cell::RefCell, rc::Rc};

use stencil_term::{Attrs, PLACEHOLDER_CHAR, Palette, Run, Underline, diacritic_number};
use stencil_ui::{
	PaintCx, Painter,
	color::{Rgb8, Rgba},
	gfx,
	style::{font_smoothing, text_style},
	text::{self, GlyphMask, InlineItem, LineHeight, Paragraph, ParagraphStyle, WhiteSpace},
};

use crate::{
	Metrics, boxdraw,
	contrast::{Corrector, selection_tint},
	images::Picture,
	look::{Back, Inks, Look, char_cols, look},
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
	/// Each row's top (px from the content box's top) when rows are not
	/// evenly spaced (surface blocks between them, a pixel scroll); empty:
	/// row `r` at `r` rows down.
	pub tops:        Vec<f32>,
	/// Clip cells to this viewport height (none for standalone previews).
	pub clip_h:      Option<f32>,
	/// The cell; nothing paints before it is measured.
	pub metrics:     Option<Metrics>,
	/// Resolves 256-color entries.
	pub palette:     Palette,
	/// Bold ANSI 0–7 text uses the bright colors.
	pub bold_bright: bool,
	/// Blinking (SGR 5) text is in its hidden phase.
	pub blink_off:   bool,
	/// Contrast corrections for the current theme.
	pub corrector:   Corrector,
	/// The emphasized search hit on screen: (row, column, columns).
	pub hit:         Option<(u16, u16, u16)>,
	/// Kitty graphics placements, in stacking order.
	pub pictures:    Vec<Picture>,
}

/// One visible row.
#[derive(Default)]
pub struct Row {
	/// The runs it shows (`None`: never drawn).
	pub runs: Option<Vec<Run>>,
	/// Where [`Row::set_from`] read the runs (`None`: set otherwise).
	source:   Option<Source>,
	/// The runs shaped at the current metrics (one paragraph per run).
	shaped:   Option<Vec<Paragraph>>,
}

/// Where a grid row's runs are read from: a screen state
/// ([`stencil_term::Screen::version`]) and the range row shown (the
/// viewport row less the display offset). Equal sources read equal runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
	/// The screen's [`stencil_term::Screen::version`].
	pub version: u64,
	/// The range row.
	pub range:   i64,
}

impl Row {
	/// Shows nothing (a surface anchor or a row outside the content); false
	/// when it already showed nothing.
	pub fn clear(&mut self) -> bool {
		self.source = None;
		if self.runs.as_ref().is_some_and(Vec::is_empty) {
			return false;
		}
		self.runs = Some(Vec::new());
		self.shaped = None;
		true
	}

	/// [`Row::set`] with the runs `read` returns, called only when `source`
	/// is not where the runs shown were read: false when they are unchanged.
	pub fn set_from(&mut self, source: Source, read: impl FnOnce() -> Vec<Run>) -> bool {
		if self.source == Some(source) {
			return false;
		}
		let changed = self.set(read());
		self.source = Some(source);
		changed
	}

	/// Shows `runs`, dropping the shaping; false when they are unchanged.
	/// Powerline separators get runs of their own ([`joins`]).
	pub fn set(&mut self, mut runs: Vec<Run>) -> bool {
		self.source = None;
		if runs.iter().any(|run| run.text.chars().any(separator)) {
			runs = runs.into_iter().flat_map(split_joins).collect();
		}
		for run in &mut runs {
			if run.text.contains(PLACEHOLDER_CHAR) {
				run.text = blank_placeholders(&run.text);
			}
		}
		if self.runs.as_ref() == Some(&runs) {
			return false;
		}
		self.runs = Some(runs);
		self.shaped = None;
		true
	}
}

impl Frame {
	/// Forgets every row's runs and shaping (new metrics or colors).
	pub fn invalidate(&mut self) {
		for row in &mut self.rows {
			*row = Row::default();
		}
	}

	/// Moves the rows read from screen state `version` to where display
	/// offset `offset` shows their range rows (row `r` shows range row
	/// `r - offset`), so a view scrolled over an unchanged screen keeps
	/// their runs and shaping; true when rows moved.
	pub fn align(&mut self, version: u64, offset: i64) -> bool {
		let Some((at, range)) = self.rows.iter().enumerate().find_map(|(at, row)| {
			row.source
				.filter(|s| s.version == version)
				.map(|s| (at, s.range))
		}) else {
			return false;
		};
		let n = self.rows.len();
		let (Ok(at), Ok(n)) = (i64::try_from(at), i64::try_from(n)) else {
			return false;
		};
		let shift = range + offset - at;
		if shift == 0 || shift.abs() >= n {
			return false;
		}
		let by = usize::try_from(shift.unsigned_abs()).unwrap_or(0);
		if shift > 0 {
			self.rows.rotate_right(by);
		} else {
			self.rows.rotate_left(by);
		}
		true
	}
}

/// A painter drawing `frame`.
pub fn painter(frame: Rc<RefCell<Frame>>) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| paint(&mut frame.borrow_mut(), cx))
}

/// Paints `frame` into the content box of `cx`.
fn paint(frame: &mut Frame, cx: &mut PaintCx<'_>) {
	let _span = tracing::trace_span!("grid_paint").entered();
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
	if let Some(h) = frame.clip_h {
		cx.scene
			.push_clip(gfx::Rect::new(cx.content.x, cx.content.y, cx.content.w, h), gfx::Radii::ZERO);
	}
	let scale = cx.scale;
	let snap = |v: f32| (v * scale).round() / scale;
	// Cells hold text in logical order: no bidi reordering on the grid.
	let para = ParagraphStyle {
		white_space: WhiteSpace::Pre,
		direction: text::Direction::LtrOverride,
		..ParagraphStyle::default()
	};
	let Frame {
		rows,
		tops: frame_tops,
		palette,
		bold_bright,
		blink_off,
		corrector,
		hit,
		pictures,
		..
	} = frame;
	draw_pictures(cx, pictures.iter().filter(|p| p.below), (ox, oy));
	let hit = *hit;
	let grid_bg = inks.tone(crate::look::Tone::Bg).to_rgba8().rgb();
	if let Some(min) = inks.contrast {
		let anchors: Vec<Rgb8> = (1..=6)
			.chain(9..=14)
			.map(|i| inks.tone(crate::look::Tone::Ansi(i)).to_rgba8().rgb())
			.collect();
		corrector.prepare(min, grid_bg, &anchors);
	}
	let window_h = cx.doc.viewport[1].max(1.0);
	let mut glyphs = Vec::new();
	for (r, row) in rows.iter_mut().enumerate() {
		let Some(runs) = &row.runs else {
			continue;
		};
		#[expect(clippy::cast_precision_loss, reason = "row index of a visible grid")]
		let top = oy + frame_tops.get(r).copied().unwrap_or(r as f32 * m.h);
		let looks: Vec<Look> = runs
			.iter()
			.map(|run| look(run, palette, *bold_bright))
			.collect();
		for (run, look) in runs.iter().zip(&looks) {
			let Some(back) = look.back else {
				continue;
			};
			// Edges on device pixels: neighboring fills meet without a seam.
			let (x0, x1) =
				(snap(ox + f32::from(run.col) * m.w), snap(ox + f32::from(run.col + run.cols) * m.w));
			let (y0, y1) = (snap(top), snap(top + m.h));
			let rect = gfx::Rect::new(x0, y0, x1 - x0, y1 - y0);
			let radii = match back {
				Back::Mark(_) => gfx::Radii::all(MARK_RADIUS),
				_ => gfx::Radii::ZERO,
			};
			let fill = match (back, inks.sel_grad) {
				(Back::Selected, Some((a, b))) => {
					let t = f64::from((top + m.h * 0.5) / window_h);
					Rgba::from(selection_tint(a, b, t, grid_bg))
				},
				_ => inks.back(back),
			};
			cx.scene.fill(rect, radii, &gfx::Paint::Solid(fill));
		}
		if let Some((_, col, cols)) = hit.filter(|h| usize::from(h.0) == r) {
			let rect = gfx::Rect::new(ox + f32::from(col) * m.w, top, f32::from(cols) * m.w, m.h);
			cx.scene
				.fill(rect, gfx::Radii::all(MARK_RADIUS), &gfx::Paint::Solid(inks.hit));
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
			let cell_bg = match look.back {
				None => Some(grid_bg),
				Some(Back::Tone(tone)) => Some(inks.tone(tone).to_rgba8().rgb()),
				Some(Back::Selected | Back::Mark(_)) => None,
			};
			if let (Some(_), Some(bg)) = (inks.contrast, cell_bg)
				&& !joins(&run.text)
			{
				let fixed = corrector.get(fg.to_rgba8().rgb(), bg);
				fg = Rgba::from(fixed).with_alpha(fg.a());
			}
			if look.attrs.contains(Attrs::DIM) {
				fg = fg.fade(DIM);
			}
			let hidden =
				look.attrs.contains(Attrs::HIDDEN) || (*blink_off && look.attrs.contains(Attrs::BLINK));
			if !hidden {
				let mask = GlyphMask::new(smoothing, fg.to_rgba8().rgb());
				// Uniform-width runs pin each character to its column so
				// fallback and wide glyphs never drift off the grid.
				let pitch = char_cols(run).map(|w| f32::from(w) * m.w);
				let starts: Vec<usize> = run.text.char_indices().map(|(i, _)| i).collect();
				// Box-drawing characters are stroked on the cell grid, not
				// shaped: a face's glyphs overshoot the cell and bead into a
				// dashed line (see [`boxdraw`]). Only one shaped as a cluster
				// of its own: one a ligature or a combining mark fused with
				// its neighbours stays with the font, which draws them all.
				let mut stroked: Vec<usize> = Vec::new();
				let boxes = run.text.chars().any(|c| boxdraw::shape(c).is_some());
				if let Some(p) = pitch.filter(|_| boxes) {
					let mut clusters: Vec<usize> = line
						.runs
						.iter()
						.flat_map(|grun| grun.glyphs.iter().map(|g| g.cluster as usize))
						.collect();
					clusters.sort_unstable();
					clusters.dedup();
					let alone = |byte: usize, len: usize| {
						let end = byte + len;
						clusters.binary_search(&byte).is_ok()
							&& (end == run.text.len() || clusters.binary_search(&end).is_ok())
					};
					let paint = gfx::Paint::Solid(fg);
					for (i, (byte, c)) in starts.iter().zip(run.text.chars()).enumerate() {
						if let Some(shape) = boxdraw::shape(c).filter(|_| alone(*byte, c.len_utf8())) {
							#[expect(clippy::cast_precision_loss, reason = "column in a visible row")]
							let x = left + i as f32 * p;
							boxdraw::draw(cx, shape, gfx::Rect::new(x, top, p, m.h), scale, &paint);
							stroked.push(*byte);
						}
					}
				}
				glyphs.clear();
				// The cluster being placed and its first glyph's shaped x.
				let mut cluster = (u32::MAX, 0.0);
				for grun in &line.runs {
					let run_glyphs = para.run_glyphs(cx.fonts, grun, mask, scale);
					for g in &grun.glyphs {
						if g.cluster != cluster.0 {
							cluster = (g.cluster, g.x);
						}
						if stroked.binary_search(&(g.cluster as usize)).is_ok() {
							continue;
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
						let (key, pen) = run_glyphs.key(g, x * scale);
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
			style.weight = if look.attrs.contains(Attrs::BOLD) {
				700.0
			} else {
				base.weight
			};
			let metrics = cx.fonts.metrics(&style);
			let t = snap(metrics.underline_thickness.max(1.0 / scale)).max(1.0 / scale);
			let width = f32::from(run.cols) * m.w;
			if strike && !hidden {
				let y = snap(baseline - metrics.x_height * 0.5 - t * 0.5);
				cx.scene.fill(
					gfx::Rect::new(left, y, width, t),
					gfx::Radii::ZERO,
					&gfx::Paint::Solid(fg),
				);
			}
			let color = look.ul_color.map_or(fg, |tone| inks.tone(tone));
			let y = snap(baseline + metrics.underline_offset);
			underline(cx, look.underline, left, y, width, t, color);
		}
	}
	draw_pictures(cx, pictures.iter().filter(|p| !p.below), (ox, oy));
	if frame.clip_h.is_some() {
		cx.scene.pop_clip();
	}
}

/// Draws `pictures` with the cells' origin at `(ox, oy)`.
fn draw_pictures<'a>(
	cx: &mut PaintCx<'_>,
	pictures: impl Iterator<Item = &'a Picture>,
	(ox, oy): (f32, f32),
) {
	for picture in pictures {
		let Some(image) = cx.image(picture.key) else {
			continue;
		};
		let clip = picture.clip;
		let rect = picture.rect;
		cx.scene
			.push_clip(gfx::Rect::new(ox + clip.x, oy + clip.y, clip.w, clip.h), gfx::Radii::ZERO);
		cx.scene.image(
			gfx::Rect::new(ox + rect.x, oy + rect.y, rect.w, rect.h),
			gfx::Radii::ZERO,
			image,
			1.0,
			gfx::Sampling::Linear,
		);
		cx.scene.pop_clip();
	}
}

/// column and image diacritics) a blank: its cell shows a piece of an
/// image ([`crate::images`]), never a glyph.
fn blank_placeholders(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	let mut in_placeholder = false;
	for c in text.chars() {
		if c == PLACEHOLDER_CHAR {
			in_placeholder = true;
			out.push(' ');
		} else if !(in_placeholder && diacritic_number(c) != 0) {
			in_placeholder = false;
			out.push(c);
		}
	}
	out
}

/// Whether `c` is a powerline separator (U+E0B0–U+E0D7: the solid and thin
/// arrows, curves and slants between prompt segments).
fn separator(c: char) -> bool {
	('\u{e0b0}'..='\u{e0d7}').contains(&c)
}

/// Whether `text` is only powerline separators and blanks: shapes drawn in
/// the color of the neighboring segment's background, which contrast
/// correction would pull away from it.
fn joins(text: &str) -> bool {
	text.chars().any(separator) && text.chars().all(|c| c == ' ' || separator(c))
}

/// `run` split where powerline separators start and end (a separator and
/// the segment text after it often share a pen), so [`joins`] sees the
/// separators alone. Runs of mixed widths or multicell text stay whole.
fn split_joins(run: Run) -> Vec<Run> {
	let mixed = run.text.chars().any(separator) && !run.text.chars().all(separator);
	let Some(w) = char_cols(&run).filter(|_| mixed && run.multicell.is_none()) else {
		return vec![run];
	};
	let mut out: Vec<Run> = Vec::new();
	let mut col = run.col;
	for c in run.text.chars() {
		match out.last_mut() {
			Some(last) if last.text.chars().next_back().map(separator) == Some(separator(c)) => {
				last.text.push(c);
				last.cols += w;
			},
			_ => out.push(Run { text: c.to_string(), col, cols: w, ..run.clone() }),
		}
		col += w;
	}
	out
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
	color: Rgba,
) {
	let paint = gfx::Paint::Solid(color);
	let line = [[x, y + t * 0.5], [x + width, y + t * 0.5]];
	match style {
		Underline::None => {},
		Underline::Straight => {
			cx.scene
				.fill(gfx::Rect::new(x, y, width, t), gfx::Radii::ZERO, &paint);
		},
		Underline::Double => {
			cx.scene
				.fill(gfx::Rect::new(x, y, width, t), gfx::Radii::ZERO, &paint);
			cx.scene
				.fill(gfx::Rect::new(x, y + 2.0 * t, width, t), gfx::Radii::ZERO, &paint);
		},
		Underline::Curly => {
			let amp = 1.5 * t;
			let step = 2.0 * amp;
			#[expect(
				clippy::cast_possible_truncation,
				clippy::cast_sign_loss,
				reason = "a row's width in steps"
			)]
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

#[cfg(test)]
mod tests {
	use stencil_term::Pen;

	use super::*;

	/// A one-run row reading `text`.
	fn runs(text: &str) -> Vec<Run> {
		vec![Run {
			text:      text.to_owned(),
			pen:       Pen::default(),
			link:      0,
			mark:      0,
			selected:  false,
			col:       0,
			cols:      1,
			multicell: None,
		}]
	}

	#[test]
	fn rows_read_from_an_unchanged_screen_follow_the_scroll() {
		let mut frame = Frame::default();
		frame.rows.resize_with(4, Row::default);
		// Display offset 2: row r shows range row r - 2.
		for (r, row) in (-2..).zip(&mut frame.rows) {
			row.set_from(Source { version: 7, range: r }, || runs(&r.to_string()));
		}
		// Another screen state moves nothing.
		assert!(!frame.align(8, 1));
		// One row towards the live end: row r shows range row r - 1, the
		// rows kept move up and the last one is read again.
		assert!(frame.align(7, 1));
		let text: Vec<&str> = frame
			.rows
			.iter()
			.map(|row| row.runs.as_deref().map_or("", |r| r[0].text.as_str()))
			.collect();
		assert_eq!(text, ["-1", "0", "1", "-2"]);
		for (r, row) in (-1..).zip(&mut frame.rows) {
			let kept = r < 2;
			let read = row.set_from(Source { version: 7, range: r }, || {
				assert!(!kept, "range row {r} is read again");
				runs(&r.to_string())
			});
			assert_eq!(read, !kept);
		}
		// Back where it was: the rows move down again.
		assert!(frame.align(7, 2));
		assert_eq!(frame.rows[0].runs.as_deref().map(|r| r[0].text.as_str()), Some("2"));
		assert_eq!(frame.rows[1].runs.as_deref().map(|r| r[0].text.as_str()), Some("-1"));
	}

	#[test]
	fn a_separator_sharing_a_pen_with_text_gets_a_run_of_its_own() {
		let run = Run {
			text:      "\u{e0b0} ~/w \u{e0b1}\u{e0b1}x".to_owned(),
			pen:       Pen::default(),
			link:      0,
			mark:      0,
			selected:  false,
			col:       3,
			cols:      9,
			multicell: None,
		};
		let mut row = Row::default();
		row.set(vec![run]);
		let parts: Vec<(&str, u16, u16, bool)> = row
			.runs
			.iter()
			.flatten()
			.map(|r| (r.text.as_str(), r.col, r.cols, joins(&r.text)))
			.collect();
		assert_eq!(parts, [
			("\u{e0b0}", 3, 1, true),
			(" ~/w ", 4, 5, false),
			("\u{e0b1}\u{e0b1}", 9, 2, true),
			("x", 11, 1, false),
		]);
	}
}
