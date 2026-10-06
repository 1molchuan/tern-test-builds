//! Vector shapes on the cell grid: the rasterizer powerline separators
//! ([`crate::powerline`]) and shaped prompt bars share, and the geometry of
//! a shaped bar ([`stencil_term::prompt_bar::ShapedBar`]) in the user's
//! [`PromptShape`].
//!
//! Filled outlines (arrows, slants, half ellipses) are rasterized to exactly
//! their cell's device pixels and drawn as cached coverage masks: the sides
//! on the cell's edges are flush with the neighbouring backgrounds and only
//! slanted or curved edges are anti-aliased. Block backgrounds are rounded
//! rects on device pixels ([`gfx::Scene::fill`] with per-corner radii) and
//! divider lines are strokes ([`gfx::Scene::stroke`]), so a bar is crisp at
//! any zoom and scale.
//!
//! A bar side is a [`Strip`]: a cap column at each end and its blocks'
//! columns between, one divider column between two blocks unless the second
//! is joined to the first. The columns are the same in every shape, so a
//! shape change moves no text: [`pieces`] decides, per shape, which of them
//! each block's background covers and what edges and lines go over the cap
//! and divider columns.

use stencil_term::Color;
use stencil_ui::{PaintCx, color::Rgba, gfx};
use tiny_skia::{FillRule, Paint, PathBuilder, PixmapMut, Stroke, Transform};

/// The cubic Bézier handle length of a quarter ellipse, per radius.
const K: f32 = 0.552_284_8;
/// Tags the bar edges' masks in the shared mask cache.
const KEY: u64 = u64::from_be_bytes(*b"tv-shape");
/// A chip's corner radius, per row height ([`PromptShape::Chips`]).
const CHIP: f32 = 0.3;

/// How shaped prompt bars draw their blocks: the edges at a side's ends
/// and between two blocks. The right side mirrors the left (its start is at
/// the row's right edge) but for the slants' lean.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PromptShape {
	/// A rounded start, thin chevrons between blocks, a pointed end.
	#[default]
	Rounded,
	/// Rounded at both ends, thin chevrons between blocks.
	Pill,
	/// Powerline arrows: a filled arrow where the background changes, a
	/// thin chevron where it doesn't; a flat start.
	Arrow,
	/// Parallelogram edges: slanted ends and dividers.
	Slanted,
	/// Flat edges, thin vertical lines between blocks of one color.
	Square,
	/// Every block a rounded chip of its own, a column apart.
	Chips,
}

impl PromptShape {
	/// Every shape, in a picker's order.
	pub const ALL: [Self; 6] =
		[Self::Rounded, Self::Pill, Self::Arrow, Self::Slanted, Self::Square, Self::Chips];

	/// The shape's name, as settings spell it.
	pub const fn name(self) -> &'static str {
		match self {
			Self::Rounded => "rounded",
			Self::Pill => "pill",
			Self::Arrow => "arrow",
			Self::Slanted => "slanted",
			Self::Square => "square",
			Self::Chips => "chips",
		}
	}

	/// The shape named `name` ([`PromptShape::name`]).
	pub fn parse(name: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|shape| shape.name() == name)
	}

	/// The shape's title, as a picker labels it.
	pub const fn title(self) -> &'static str {
		match self {
			Self::Rounded => "Rounded",
			Self::Pill => "Pill",
			Self::Arrow => "Arrow",
			Self::Slanted => "Slanted",
			Self::Square => "Square",
			Self::Chips => "Chips",
		}
	}

	/// The edge between two blocks: its fill where their backgrounds differ,
	/// its line where they are the same.
	const fn divider(self) -> Edge {
		match self {
			Self::Rounded | Self::Pill | Self::Arrow | Self::Chips => Edge::Arrow,
			Self::Slanted => Edge::Slant,
			Self::Square => Edge::Mid,
		}
	}
}

/// How an outline is drawn, in cell units (0 at the left / top edge, 1 at
/// the right / bottom).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outline {
	/// A filled polygon with these corners.
	Fill(&'static [[f32; 2]]),
	/// A polyline through these points, one light box-drawing stroke thick.
	Line(&'static [[f32; 2]]),
	/// A half ellipse spanning the cell's height from its left (`right`) or
	/// right edge to the opposite one: filled, or its arc as a light stroke.
	Half {
		/// Bulging to the right, from the left edge.
		right: bool,
		/// Filled rather than stroked.
		solid: bool,
	},
}

/// ▶: the cell's left edge to a point in the middle of its right edge.
pub const RIGHT: &[[f32; 2]] = &[[0.0, 0.0], [1.0, 0.5], [0.0, 1.0]];
/// ◀: [`RIGHT`] mirrored.
pub const LEFT: &[[f32; 2]] = &[[1.0, 0.0], [0.0, 0.5], [1.0, 1.0]];
/// ◤: the upper left half.
pub const UPPER_LEFT: &[[f32; 2]] = &[[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
/// ◥: the upper right half.
pub const UPPER_RIGHT: &[[f32; 2]] = &[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]];
/// ◢: the lower right half.
pub const LOWER_RIGHT: &[[f32; 2]] = &[[1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
/// ◣: the lower left half.
pub const LOWER_LEFT: &[[f32; 2]] = &[[0.0, 0.0], [1.0, 1.0], [0.0, 1.0]];

/// `rect` on device pixels, snapped as the grid snaps cell backgrounds, and
/// its size in device pixels; `None` when it covers no pixel.
pub fn device_box(rect: gfx::Rect, scale: f32) -> Option<(gfx::Rect, [u32; 2])> {
	let snap = |v: f32| (v * scale).round() / scale;
	let (x0, x1, y0, y1) = (snap(rect.x), snap(rect.right()), snap(rect.y), snap(rect.bottom()));
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "a cell's size in device pixels"
	)]
	let px = |v: f32| (v * scale).round().max(0.0) as u32;
	let size = [px(x1 - x0), px(y1 - y0)];
	(size[0] > 0 && size[1] > 0).then(|| (gfx::Rect::new(x0, y0, x1 - x0, y1 - y0), size))
}

/// Paints `outline` over `rect` (a cell's box on the grid), tinted `paint`;
/// `key` names the outline in the shared mask cache (one key per outline).
pub fn sprite(
	cx: &mut PaintCx<'_>,
	key: u64,
	outline: Outline,
	rect: gfx::Rect,
	scale: f32,
	paint: &gfx::Paint,
) {
	let Some((rect, size)) = device_box(rect, scale) else {
		return;
	};
	let draw = |pix: &mut PixmapMut<'_>| rasterize(outline, pix);
	if let Some(mask) = cx.vector_mask(key, size, &draw) {
		cx.scene.mask(rect, mask, paint);
	}
}

/// Draws `outline` as coverage over the whole of `pix`, the cell's pixels.
pub fn rasterize(outline: Outline, pix: &mut PixmapMut<'_>) {
	#[expect(clippy::cast_precision_loss, reason = "a cell's size in device pixels")]
	let (w, h) = (pix.width() as f32, pix.height() as f32);
	// The light stroke of box drawing (see `boxdraw::Cell`).
	let t = (w / 8.0).round().max(1.0);
	let mut pb = PathBuilder::new();
	let solid = match outline {
		Outline::Fill(points) | Outline::Line(points) => {
			for (i, &[x, y]) in points.iter().enumerate() {
				if i == 0 {
					pb.move_to(x * w, y * h);
				} else {
					pb.line_to(x * w, y * h);
				}
			}
			if matches!(outline, Outline::Fill(_)) {
				pb.close();
			}
			matches!(outline, Outline::Fill(_))
		},
		Outline::Half { right, solid } => {
			// A stroked arc runs half a stroke inside the cell, so its outer
			// edge is where the solid half's is.
			let inset = if solid { 0.0 } else { t * 0.5 };
			let (rx, ry) = (w - inset, h * 0.5 - inset);
			let (cx, cy) = (if right { 0.0 } else { w }, h * 0.5);
			let s = if right { 1.0 } else { -1.0 };
			pb.move_to(cx, cy - ry);
			pb.cubic_to(cx + s * K * rx, cy - ry, cx + s * rx, cy - K * ry, cx + s * rx, cy);
			pb.cubic_to(cx + s * rx, cy + K * ry, cx + s * K * rx, cy + ry, cx, cy + ry);
			if solid {
				pb.close();
			}
			solid
		},
	};
	let Some(path) = pb.finish() else {
		return;
	};
	let paint = Paint::default();
	if solid {
		pix.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
	} else {
		let stroke = Stroke { width: t, ..Stroke::default() };
		pix.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
	}
}

// ---------------------------------------------------------------- bars

/// One side of a shaped bar on its row: a cap column at each end, its
/// blocks between them with a divider column before every block not joined
/// to the one before it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Strip {
	/// Its leftmost column on the row.
	pub col:      u16,
	/// Columns it spans, caps included.
	pub cols:     u16,
	/// Drawn from the right: the right side, whose start is at the row's
	/// right edge. Columns in [`Strip::blocks`] count from the start.
	pub mirrored: bool,
	/// Its blocks from the start, at least one.
	pub blocks:   Vec<Slab>,
}

/// One block's columns in a [`Strip`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slab {
	/// Its first column, counted from the strip's start (the start cap is
	/// column 0).
	pub at:   u16,
	/// The columns its text takes.
	pub cols: u16,
	/// Its background.
	pub bg:   Color,
}

impl Strip {
	/// The row column of column `c` counted from the strip's start.
	const fn column(&self, c: u16) -> u16 {
		if self.mirrored {
			self.col + self.cols - 1 - c
		} else {
			self.col + c
		}
	}

	/// The row columns `start..end` (counted from the strip's start) cover.
	const fn span(&self, start: u16, end: u16) -> (u16, u16) {
		if self.mirrored {
			(self.col + self.cols - end, self.col + self.cols - start)
		} else {
			(self.col + start, self.col + end)
		}
	}

	/// Whether row column `col` shows one of its blocks' text.
	pub fn covers(&self, col: u16) -> bool {
		self.blocks.iter().any(|slab| {
			let (a, b) = self.span(slab.at, slab.at + slab.cols);
			(a..b).contains(&col)
		})
	}
}

/// A shaped bar's backgrounds on a row: its sides and whether it is a past
/// prompt's (drawn faded toward the grid's background).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plates {
	/// The sides with blocks.
	pub strips: Vec<Strip>,
	/// A past prompt's bar.
	pub past:   bool,
}

/// How a block background's end is cornered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Round {
	/// Square corners.
	Flat,
	/// Half the row high: a pill's end, as far as the background's width
	/// allows.
	Full,
	/// A chip's corners ([`CHIP`] of the row high, at most a column).
	Chip,
}

/// An edge drawn over a cap or divider column, as the side runs from its
/// start (left to right; mirrored on the right side).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
	/// ▶: an arrow's point. Filled: the earlier block's part.
	Arrow,
	/// `/`: from the column's top right to its bottom left (on either side).
	/// Filled: the part before it.
	Slant,
	/// `/` filled after it: a slanted start.
	Lead,
	/// A vertical line through the middle. Filled: the half before it.
	Mid,
}

impl Edge {
	/// The polygon of its fill and the polyline of its line, on a mirrored
	/// side or not. Slants keep their lean on the right side (a
	/// parallelogram, as powerlevel10k's slanted separators): only which
	/// half is filled swaps.
	const fn outline(self, mirrored: bool) -> (&'static [[f32; 2]], &'static [[f32; 2]]) {
		const SLASH: &[[f32; 2]] = &[[1.0, 0.0], [0.0, 1.0]];
		const MID: &[[f32; 2]] = &[[0.5, 0.0], [0.5, 1.0]];
		const HALF: &[[f32; 2]] = &[[0.0, 0.0], [0.5, 0.0], [0.5, 1.0], [0.0, 1.0]];
		const OTHER_HALF: &[[f32; 2]] = &[[0.5, 0.0], [1.0, 0.0], [1.0, 1.0], [0.5, 1.0]];
		match (self, mirrored) {
			(Self::Arrow, false) => (RIGHT, RIGHT),
			(Self::Arrow, true) => (LEFT, LEFT),
			(Self::Slant, false) | (Self::Lead, true) => (UPPER_LEFT, SLASH),
			(Self::Slant, true) | (Self::Lead, false) => (LOWER_RIGHT, SLASH),
			(Self::Mid, false) => (HALF, MID),
			(Self::Mid, true) => (OTHER_HALF, MID),
		}
	}

	/// Its slot in the mask cache's keys.
	const fn id(self, mirrored: bool) -> u64 {
		let n = match self {
			Self::Arrow => 0,
			Self::Slant => 1,
			Self::Lead => 2,
			Self::Mid => 3,
		};
		n * 2 + mirrored as u64
	}
}

/// What a strip draws, in its own columns (counted from its start).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece {
	/// A background over columns `start..end`, cornered at the strip's
	/// start side by `first` and at its end side by `last`.
	Back { start: u16, end: u16, bg: Color, first: Round, last: Round },
	/// `edge` filled in `bg` over column `col`.
	Fill { col: u16, edge: Edge, bg: Color },
	/// `edge`'s line over column `col`, on a `bg` background: a thin
	/// divider in a shade of it.
	Line { col: u16, edge: Edge, bg: Color },
}

/// What `strip` draws in `shape`: backgrounds first, then the edges over
/// them.
pub fn pieces(shape: PromptShape, strip: &Strip) -> Vec<Piece> {
	let blocks = &strip.blocks;
	let (Some(first), Some(last)) = (blocks.first(), blocks.last()) else {
		return Vec::new();
	};
	let end = strip.cols.saturating_sub(1);
	let chip = shape == PromptShape::Chips;
	let mut backs: Vec<(u16, u16)> = blocks.iter().map(|b| (b.at, b.at + b.cols)).collect();
	let mut edges = Vec::new();
	let (start_round, end_round) = match shape {
		PromptShape::Rounded => (Round::Full, Round::Flat),
		PromptShape::Pill => (Round::Full, Round::Full),
		PromptShape::Chips => (Round::Chip, Round::Chip),
		PromptShape::Arrow | PromptShape::Slanted | PromptShape::Square => (Round::Flat, Round::Flat),
	};
	match shape {
		PromptShape::Rounded | PromptShape::Arrow => {
			backs[0].0 = 0;
			edges.push(Piece::Fill { col: end, edge: Edge::Arrow, bg: last.bg });
		},
		PromptShape::Pill | PromptShape::Square => {
			backs[0].0 = 0;
			let n = backs.len();
			backs[n - 1].1 = strip.cols;
		},
		PromptShape::Slanted => {
			edges.push(Piece::Fill { col: 0, edge: Edge::Lead, bg: first.bg });
			edges.push(Piece::Fill { col: end, edge: Edge::Slant, bg: last.bg });
		},
		PromptShape::Chips => {},
	}
	for (i, pair) in blocks.windows(2).enumerate() {
		let (a, b) = (pair[0], pair[1]);
		let col = a.at + a.cols;
		// Joined, or chips: no divider.
		if b.at == col || chip {
			continue;
		}
		let edge = shape.divider();
		if a.bg == b.bg {
			backs[i].1 = col + 1;
			edges.push(Piece::Line { col, edge, bg: a.bg });
		} else {
			backs[i + 1].0 = col;
			edges.push(Piece::Fill { col, edge, bg: a.bg });
		}
	}
	// Whether block `i` is joined to the one before it (one chip with it).
	let joined = |i: usize| i > 0 && blocks[i].at == blocks[i - 1].at + blocks[i - 1].cols;
	let n = backs.len();
	// Each background runs a column on under the next one's, which is
	// painted over it: neighbours overlap rather than meet on an edge.
	for i in 1..n {
		if !chip || joined(i) {
			backs[i - 1].1 = backs[i - 1].1.max(backs[i].0 + 1);
		}
	}
	let mut out: Vec<Piece> = backs
		.into_iter()
		.zip(blocks)
		.enumerate()
		.map(|(i, ((start, end), slab))| Piece::Back {
			start,
			end,
			bg: slab.bg,
			first: if i == 0 || (chip && !joined(i)) {
				start_round
			} else {
				Round::Flat
			},
			last: if i + 1 == n || (chip && !joined(i + 1)) {
				end_round
			} else {
				Round::Flat
			},
		})
		.collect();
	out.extend(edges);
	out
}

/// The color of a divider line on background `bg`: `mix` of the way toward
/// white on a dark background, toward black on a light one.
pub fn rule(bg: Rgba, mix: f32) -> Rgba {
	let luma = 0.2126f32.mul_add(bg.r(), 0.7152f32.mul_add(bg.g(), 0.0722 * bg.b()));
	let to = if luma < 0.5 {
		Rgba::new(1.0, 1.0, 1.0, bg.a())
	} else {
		Rgba::new(0.0, 0.0, 0.0, bg.a())
	};
	self::mix(bg, to, mix)
}

/// `t` of the way from `a` to `b`, componentwise.
pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
	Rgba(std::array::from_fn(|i| (b.0[i] - a.0[i]).mul_add(t, a.0[i])))
}

/// A row's geometry for [`draw`]: where its cells start and their size.
#[derive(Clone, Copy, Debug)]
pub struct Cells {
	/// The row's left edge (px).
	pub x:     f32,
	/// The row's top (px).
	pub top:   f32,
	/// A cell's width (px).
	pub w:     f32,
	/// The row's height (px).
	pub h:     f32,
	/// Device pixels per px.
	pub scale: f32,
}

/// One thing a strip paints, on device pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum Prim {
	/// A block's background: a rounded rect.
	Rect {
		/// Its box.
		rect:  gfx::Rect,
		/// Its corners.
		radii: gfx::Radii,
		/// Its color.
		color: Rgba,
	},
	/// A filled edge: `polygon` (in column units) over a column's box,
	/// reaching [`OVERLAP`] past the side it shares with its block.
	Mask {
		/// Names the mask in the shared mask cache.
		key:     u64,
		/// The box, on device pixels, overlap included.
		rect:    gfx::Rect,
		/// Its size in device pixels.
		size:    [u32; 2],
		/// The polygon, in the column's units.
		polygon: &'static [[f32; 2]],
		/// The side the overlap is on.
		side:    Side,
		/// Its color.
		color:   Rgba,
	},
	/// A thin divider: a polyline with round joins and caps.
	Line {
		/// Its points.
		points: Vec<[f32; 2]>,
		/// Its width.
		width:  f32,
		/// Its color.
		color:  Rgba,
	},
}

/// The side of a column a filled edge shares with its block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
	/// The column's left edge.
	Left,
	/// Its right edge.
	Right,
}

impl Side {
	/// The side `polygon` (in column units) runs a whole edge along: the
	/// one whose two corners it holds.
	fn of(polygon: &[[f32; 2]]) -> Self {
		let on = |x: f32| {
			polygon
				.iter()
				.filter(|p| (p[0] - x).abs() < f32::EPSILON)
				.count()
		};
		if on(0.0) >= on(1.0) {
			Self::Left
		} else {
			Self::Right
		}
	}
}

/// Device pixels a filled edge reaches into the block beside it, so the two
/// overlap instead of meeting on a shared edge (two anti-aliased edges on
/// one line let the background through).
pub const OVERLAP: u32 = 1;
/// How far a divider line stays off the bar's top and bottom, per row
/// height.
const INSET: f32 = 0.22;
/// How far a divider line stays off its column's sides, per cell width.
const SIDE: f32 = 0.25;

/// What `strip` paints in `shape` on the row `at`, in order: backgrounds,
/// then edges. Every flat edge is on device pixels; a block's background
/// runs on under the next block's (painted over it) so neighbours never
/// meet on a shared edge, and a filled edge overlaps its block by
/// [`OVERLAP`]. Divider lines are a device pixel or two wide, inset from
/// the bar's top and bottom, their ends on pixel centers, `mix` of the way
/// off their background ([`rule`]); each color goes through `color`.
pub fn prims(
	shape: PromptShape,
	strip: &Strip,
	at: Cells,
	mix: f32,
	color: &dyn Fn(Color) -> Rgba,
) -> Vec<Prim> {
	let Cells { x, top, w, h, scale } = at;
	let snap = |v: f32| (v * scale).round() / scale;
	let (y0, y1) = (snap(top), snap(top + h));
	let edge_x = |c: u16| snap(x + f32::from(c) * w);
	let pieces = pieces(shape, strip);
	let mut out = Vec::with_capacity(pieces.len());
	for piece in pieces {
		match piece {
			Piece::Back { start, end, bg, first, last } => {
				let (a, b) = strip.span(start, end);
				let (x0, x1) = (edge_x(a), edge_x(b));
				let width = x1 - x0;
				let both = first != Round::Flat && last != Round::Flat;
				let radius = |round: Round| -> f32 {
					let r = match round {
						Round::Flat => 0.0,
						Round::Full => (y1 - y0) * 0.5,
						Round::Chip => snap(((y1 - y0) * CHIP).min(w)),
					};
					r.min(if both { width * 0.5 } else { width })
				};
				let (left, right) = if strip.mirrored {
					(radius(last), radius(first))
				} else {
					(radius(first), radius(last))
				};
				let radii = gfx::Radii { tl: [left; 2], bl: [left; 2], tr: [right; 2], br: [right; 2] };
				let rect = gfx::Rect::new(x0, y0, width, y1 - y0);
				out.push(Prim::Rect { rect, radii, color: color(bg) });
			},
			Piece::Fill { col, edge, bg } => {
				let (polygon, _) = edge.outline(strip.mirrored);
				let c = strip.column(col);
				let column = gfx::Rect::new(edge_x(c), y0, edge_x(c + 1) - edge_x(c), y1 - y0);
				let Some((mut rect, mut size)) = device_box(column, scale) else {
					continue;
				};
				let side = Side::of(polygon);
				#[expect(clippy::cast_precision_loss, reason = "a pixel or two")]
				let reach = OVERLAP as f32 / scale;
				if side == Side::Left {
					rect.x -= reach;
				}
				rect.w += reach;
				size[0] += OVERLAP;
				let key = KEY ^ edge.id(strip.mirrored);
				out.push(Prim::Mask { key, rect, size, polygon, side, color: color(bg) });
			},
			Piece::Line { col, edge, bg } => {
				let (_, line) = edge.outline(strip.mirrored);
				let c = strip.column(col);
				let (cx0, cx1) = (edge_x(c), edge_x(c + 1));
				// About a device pixel per 30 of the row's height.
				let px = ((y1 - y0) * scale / 30.0).round().max(1.0);
				let width = px / scale;
				// A line an odd number of pixels wide is crisp centered on a
				// pixel's center, an even one on a pixel's edge.
				let odd = px % 2.0 == 1.0;
				let on = |v: f32| {
					if odd {
						((v * scale).floor() + 0.5) / scale
					} else {
						snap(v)
					}
				};
				let inset = (cx1 - cx0) * SIDE;
				let (lx0, lx1) = (on(cx0 + inset), on(cx1 - inset));
				let pad = (y1 - y0) * INSET;
				let (ly0, ly1) = (on(y0 + pad), on(y1 - pad));
				let points = line
					.iter()
					.map(|&[px, py]| {
						let y = if py <= 0.0 {
							ly0
						} else if py >= 1.0 {
							ly1
						} else {
							on(py.mul_add(ly1 - ly0, ly0))
						};
						[px.mul_add(lx1 - lx0, lx0), y]
					})
					.collect();
				out.push(Prim::Line { points, width, color: rule(color(bg), mix) });
			},
		}
	}
	out
}

/// Paints `strip` in `shape` on the row `at` ([`prims`]).
pub fn draw(
	cx: &mut PaintCx<'_>,
	shape: PromptShape,
	strip: &Strip,
	at: Cells,
	mix: f32,
	color: &dyn Fn(Color) -> Rgba,
) {
	for prim in prims(shape, strip, at, mix, color) {
		match prim {
			Prim::Rect { rect, radii, color } => cx.scene.fill(rect, radii, &gfx::Paint::Solid(color)),
			Prim::Mask { key, rect, size, polygon, side, color } => {
				let draw = |pix: &mut PixmapMut<'_>| rasterize_edge(polygon, side, pix);
				if let Some(mask) = cx.vector_mask(key, size, &draw) {
					cx.scene.mask(rect, mask, &gfx::Paint::Solid(color));
				}
			},
			Prim::Line { points, width, color } => {
				cx.scene
					.stroke(&points, width, &gfx::Paint::Solid(color), None, true);
			},
		}
	}
}

/// Draws filled edge `polygon` (in column units) over `pix`: the column is
/// all but its first [`OVERLAP`] pixels (`side` left) or its last, which
/// carry the polygon's edge on that side on into the block beside it.
pub fn rasterize_edge(polygon: &[[f32; 2]], side: Side, pix: &mut PixmapMut<'_>) {
	#[expect(clippy::cast_precision_loss, reason = "a cell's size in device pixels")]
	let (w, h, o) = (pix.width() as f32, pix.height() as f32, OVERLAP as f32);
	let cw = w - o;
	let (shift, edge) = match side {
		Side::Left => (o, 0.0),
		Side::Right => (0.0, 1.0),
	};
	let mut pb = PathBuilder::new();
	for (i, &[x, y]) in polygon.iter().enumerate() {
		let (px, py) = (x.mul_add(cw, shift), y * h);
		if i == 0 {
			pb.move_to(px, py);
		} else {
			pb.line_to(px, py);
		}
	}
	pb.close();
	// The overlap: the polygon's whole side, carried on as a band.
	let ys: Vec<f32> = polygon
		.iter()
		.filter(|p| (p[0] - edge).abs() < f32::EPSILON)
		.map(|p| p[1] * h)
		.collect();
	if let (Some(&a), Some(&b)) =
		(ys.iter().min_by(|a, b| a.total_cmp(b)), ys.iter().max_by(|a, b| a.total_cmp(b)))
		&& let Some(band) = tiny_skia::Rect::from_ltrb(
			if side == Side::Left { 0.0 } else { cw },
			a,
			if side == Side::Left { o } else { w },
			b,
		) {
		pb.push_rect(band);
	}
	let Some(path) = pb.finish() else {
		return;
	};
	pix.fill_path(&path, &Paint::default(), FillRule::Winding, Transform::identity(), None);
}

#[cfg(test)]
mod tests {
	use tiny_skia::Pixmap;

	use super::*;

	const A: Color = Color::Indexed(236);
	const B: Color = Color::Indexed(31);

	/// A strip of blocks (columns, background, joined) from column 0, with
	/// its caps and dividers.
	fn strip(blocks: &[(u16, Color, bool)], mirrored: bool) -> Strip {
		let mut at = 1;
		let mut slabs = Vec::new();
		for (i, &(cols, bg, joined)) in blocks.iter().enumerate() {
			if i > 0 && !joined {
				at += 1;
			}
			slabs.push(Slab { at, cols, bg });
			at += cols;
		}
		Strip { col: 0, cols: at + 1, mirrored, blocks: slabs }
	}

	/// What covers each of `strip`'s columns, from its start: `#` a flat
	/// background, `(`/`)` a rounded end, `>` a filled edge (over a
	/// background or not), `|` a line, `.` nothing.
	fn cover(shape: PromptShape, strip: &Strip) -> String {
		let mut row = vec!['.'; usize::from(strip.cols)];
		for piece in pieces(shape, strip) {
			match piece {
				Piece::Back { start, end, first, last, .. } => {
					for c in start..end {
						row[usize::from(c)] = '#';
					}
					if first != Round::Flat {
						row[usize::from(start)] = '(';
					}
					if last != Round::Flat {
						row[usize::from(end - 1)] = ')';
					}
				},
				Piece::Fill { col, .. } => row[usize::from(col)] = '>',
				Piece::Line { col, .. } => row[usize::from(col)] = '|',
			}
		}
		row.into_iter().collect()
	}

	#[test]
	fn names_round_trip() {
		for shape in PromptShape::ALL {
			assert_eq!(PromptShape::parse(shape.name()), Some(shape));
		}
		assert_eq!(PromptShape::parse("blob"), None);
		assert_eq!(PromptShape::default(), PromptShape::Rounded);
	}

	/// Two blocks of one color and a third of another, joined to the second.
	/// Every shape but chips covers every column with no gap; text columns
	/// always have a flat background under them.
	#[test]
	fn each_shape_covers_its_strip() {
		let s = strip(&[(3, A, false), (2, A, false), (2, B, true)], false);
		assert_eq!(s.cols, 10);
		let expect = [
			(PromptShape::Rounded, "(###|####>"),
			(PromptShape::Pill, "(###|####)"),
			(PromptShape::Arrow, "####|####>"),
			(PromptShape::Slanted, ">###|####>"),
			(PromptShape::Square, "####|#####"),
			(PromptShape::Chips, ".(#).(##)."),
		];
		for (shape, row) in expect {
			assert_eq!(cover(shape, &s), row, "{shape:?}");
		}
	}

	#[test]
	fn a_change_of_background_fills_the_divider_where_the_same_one_draws_a_line() {
		let s = strip(&[(2, A, false), (2, B, false)], false);
		let arrow = pieces(PromptShape::Arrow, &s);
		// The second block's background takes the divider column, the
		// first's arrow drawn over it.
		assert!(arrow.contains(&Piece::Back {
			start: 3,
			end:   6,
			bg:    B,
			first: Round::Flat,
			last:  Round::Flat,
		}));
		assert!(arrow.contains(&Piece::Fill { col: 3, edge: Edge::Arrow, bg: A }));
		assert!(!arrow.iter().any(|p| matches!(p, Piece::Line { .. })));
		let same = strip(&[(2, A, false), (2, A, false)], false);
		assert!(pieces(PromptShape::Arrow, &same).contains(&Piece::Line {
			col:  3,
			edge: Edge::Arrow,
			bg:   A,
		}));
		let slanted = pieces(PromptShape::Slanted, &s);
		assert!(slanted.contains(&Piece::Fill { col: 3, edge: Edge::Slant, bg: A }));
		let square = pieces(PromptShape::Square, &s);
		assert!(square.contains(&Piece::Fill { col: 3, edge: Edge::Mid, bg: A }));
	}

	/// The right side runs from the row's right edge: its first block, its
	/// start cap, lands rightmost.
	#[test]
	fn the_right_side_mirrors_the_left() {
		let mut s = strip(&[(3, A, false), (2, B, false)], true);
		s.col = 20;
		assert_eq!(s.column(0), 27, "the start cap at the right end");
		assert_eq!(s.column(7), 20, "the end cap at the left end");
		assert_eq!(s.span(1, 4), (24, 27), "the first block's text");
		assert!(s.covers(24) && s.covers(26) && s.covers(21) && !s.covers(23) && !s.covers(27));
		assert_eq!(Edge::Arrow.outline(true).0, LEFT);
	}

	/// The coverage of `outline` on a `w`×`h` px cell, one row per `Vec`.
	fn coverage(outline: Outline, w: u32, h: u32) -> Vec<Vec<u8>> {
		let mut pix = Pixmap::new(w, h).unwrap();
		rasterize(outline, &mut pix.as_mut());
		pix.pixels()
			.chunks(w as usize)
			.map(|row| row.iter().map(|p| p.alpha()).collect())
			.collect()
	}

	/// A slanted edge meets the backgrounds on both sides: the part left of
	/// the `/` is full along the column's left edge and top, the part right
	/// of it along its right edge and bottom, and together they cover the
	/// column once. The right side fills the other part of the same `/`.
	#[test]
	fn slants_reach_the_cell_edges_and_tile() {
		for (w, h) in [(9, 26), (8, 23), (17, 51)] {
			let (wu, hu) = (w as usize, h as usize);
			for mirrored in [false, true] {
				let (before, line) = Edge::Slant.outline(mirrored);
				let (lead, _) = Edge::Lead.outline(mirrored);
				assert_eq!(line, Edge::Slant.outline(!mirrored).1, "one lean");
				let (left, right) = if mirrored {
					(lead, before)
				} else {
					(before, lead)
				};
				let a = coverage(Outline::Fill(left), w, h);
				let b = coverage(Outline::Fill(right), w, h);
				for (y, row) in a.iter().enumerate().take(hu * 3 / 4) {
					assert_eq!(row[0], 255, "left part's left edge at row {y} of {w}×{h}");
				}
				for (y, row) in b.iter().enumerate().skip(hu / 4) {
					assert_eq!(row[wu - 1], 255, "right part's right edge at row {y} of {w}×{h}");
				}
				assert_eq!(a[0][wu - 2], 255, "left part's top of {w}×{h}");
				assert_eq!(b[hu - 1][1], 255, "right part's bottom of {w}×{h}");
				for (y, (ra, rb)) in a.iter().zip(&b).enumerate() {
					for (x, (&pa, &pb)) in ra.iter().zip(rb).enumerate() {
						let sum = u16::from(pa) + u16::from(pb);
						assert!((250..=260).contains(&sum), "({x},{y}) of {w}×{h}: {pa}+{pb}");
					}
				}
			}
		}
	}

	/// The arrow ends a strip with its base flush against the last block
	/// and its point at the column's far edge; mirrored, the other way.
	#[test]
	fn the_end_arrow_spans_its_column() {
		let (w, h) = (9u32, 26u32);
		let right = coverage(Outline::Fill(Edge::Arrow.outline(false).0), w, h);
		let left = coverage(Outline::Fill(Edge::Arrow.outline(true).0), w, h);
		let last = w as usize - 1;
		for y in 2..h as usize - 2 {
			assert_eq!(right[y][0], 255, "▶ base at row {y}");
			assert_eq!(left[y][last], 255, "◀ base at row {y}");
		}
		assert!(right[h as usize / 2][last] > 0 && left[h as usize / 2][0] > 0, "points");
		assert_eq!(right[0][last], 0, "nothing past the slants");
	}

	/// A divider's middle fill takes exactly the half before the line.
	#[test]
	fn the_square_divider_fills_half_its_column() {
		let half = coverage(Outline::Fill(Edge::Mid.outline(false).0), 10, 20);
		assert!(
			half
				.iter()
				.all(|row| row[..5] == [255; 5] && row[5..] == [0; 5])
		);
		let other = coverage(Outline::Fill(Edge::Mid.outline(true).0), 10, 20);
		assert!(
			other
				.iter()
				.all(|row| row[..5] == [0; 5] && row[5..] == [255; 5])
		);
	}

	#[test]
	fn divider_lines_are_a_shade_off_their_background() {
		let dark = rule(Rgba::new(0.1, 0.1, 0.1, 1.0), 0.3);
		assert!(dark.r() > 0.1 && dark.r() < 0.5);
		let light = rule(Rgba::new(0.9, 0.9, 0.9, 1.0), 0.3);
		assert!(light.r() < 0.9 && light.r() > 0.5);
	}

	/// `prims` composited on the CPU into a transparent `w`×`h` px pixmap,
	/// moved `shift` device pixels right and down (a layer composited off the
	/// pixel grid): each opaque, so a pixel the bar covers is opaque and one
	/// letting the theme's background through is not.
	fn composite(prims: &[Prim], scale: f32, shift: f32, w: u32, h: u32) -> Pixmap {
		let mut pix = Pixmap::new(w, h).unwrap();
		let at = |x: f32, y: f32| (x.mul_add(scale, shift), y.mul_add(scale, shift));
		let paint = |c: Rgba| {
			let mut p = Paint::default();
			p.set_color_rgba8(
				(c.r() * 255.0) as u8,
				(c.g() * 255.0) as u8,
				(c.b() * 255.0) as u8,
				255,
			);
			p
		};
		for prim in prims {
			match prim {
				Prim::Rect { rect, radii, color } => {
					let (x0, y0) = at(rect.x, rect.y);
					let (x1, y1) = at(rect.right(), rect.bottom());
					let (l, r) = (radii.tl[0] * scale, radii.tr[0] * scale);
					let mut pb = PathBuilder::new();
					pb.move_to(x0 + l, y0);
					pb.line_to(x1 - r, y0);
					pb.cubic_to(x1 - r + K * r, y0, x1, y0 + r - K * r, x1, y0 + r);
					pb.line_to(x1, y1 - r);
					pb.cubic_to(x1, y1 - r + K * r, x1 - r + K * r, y1, x1 - r, y1);
					pb.line_to(x0 + l, y1);
					pb.cubic_to(x0 + l - K * l, y1, x0, y1 - l + K * l, x0, y1 - l);
					pb.line_to(x0, y0 + l);
					pb.cubic_to(x0, y0 + l - K * l, x0 + l - K * l, y0, x0 + l, y0);
					pb.close();
					let path = pb.finish().unwrap();
					pix.fill_path(&path, &paint(*color), FillRule::Winding, Transform::identity(), None);
				},
				Prim::Mask { rect, size, polygon, side, color, .. } => {
					let mut mask = Pixmap::new(size[0], size[1]).unwrap();
					rasterize_edge(polygon, *side, &mut mask.as_mut());
					let mut tinted = Pixmap::new(size[0], size[1]).unwrap();
					tinted
						.fill(tiny_skia::Color::from_rgba(color.r(), color.g(), color.b(), 1.0).unwrap());
					let mask = tiny_skia::Mask::from_pixmap(mask.as_ref(), tiny_skia::MaskType::Alpha);
					tinted.apply_mask(&mask);
					let (x, y) = at(rect.x, rect.y);
					let quality = tiny_skia::PixmapPaint {
						quality: tiny_skia::FilterQuality::Bilinear,
						..tiny_skia::PixmapPaint::default()
					};
					pix.draw_pixmap(
						0,
						0,
						tinted.as_ref(),
						&quality,
						Transform::from_translate(x, y),
						None,
					);
				},
				Prim::Line { points, width, color } => {
					let mut pb = PathBuilder::new();
					for (i, &[x, y]) in points.iter().enumerate() {
						let (x, y) = at(x, y);
						if i == 0 {
							pb.move_to(x, y);
						} else {
							pb.line_to(x, y);
						}
					}
					let stroke = Stroke {
						width: width * scale,
						line_cap: tiny_skia::LineCap::Round,
						line_join: tiny_skia::LineJoin::Round,
						..Stroke::default()
					};
					let path = pb.finish().unwrap();
					pix.stroke_path(&path, &paint(*color), &stroke, Transform::identity(), None);
				},
			}
		}
		pix
	}

	/// The user's bug: a thin line of the theme's background through the bar
	/// where a divider's column met the next block's cells. At fractional
	/// cell widths, scales and layer offsets, every pixel of a bar between
	/// its caps (its blocks' text and the dividers between them) is the
	/// bar's, in every shape and on both sides.
	#[test]
	fn no_background_shows_through_a_bar() {
		let blocks = [(3, A, false), (4, A, false), (2, B, false), (3, Color::Indexed(1), true)];
		let colors = |c: Color| match c {
			Color::Indexed(i) => Rgba::new(f32::from(i) / 255.0, 0.3, 0.6, 1.0),
			_ => Rgba::new(0.5, 0.5, 0.5, 1.0),
		};
		for shape in PromptShape::ALL {
			for mirrored in [false, true] {
				let mut s = strip(&blocks, mirrored);
				s.col = 3;
				for (w, h, scale) in [(7.83, 24.1, 1.0), (8.43, 18.46, 1.5), (9.61, 25.56, 2.0)] {
					for shift in [0.0, 0.37, 0.5] {
						let at = Cells { x: 14.3, top: 10.7, w, h, scale };
						let prims = prims(shape, &s, at, 0.3, &colors);
						let (pw, ph) =
							(((14.3 + 22.0 * w) * scale) as u32 + 4, ((12.0 + h) * scale) as u32 + 4);
						let pix = composite(&prims, scale, shift, pw, ph);
						let dev = |v: f32| v.mul_add(scale, shift);
						// The text columns of each chip, or of the whole bar.
						let spans: Vec<(u16, u16)> = if shape == PromptShape::Chips {
							let mut spans: Vec<(u16, u16)> = Vec::new();
							for slab in &s.blocks {
								let next = s.span(slab.at, slab.at + slab.cols);
								match spans.last_mut() {
									Some(last) if last.1 == next.0 || last.0 == next.1 => {
										*last = (last.0.min(next.0), last.1.max(next.1));
									},
									_ => spans.push(next),
								}
							}
							spans
						} else {
							vec![s.span(1, s.cols - 1)]
						};
						let (y0, y1) = (dev(10.7 + h * 0.35) as u32, dev(10.7 + h * 0.65) as u32);
						for (a, b) in spans {
							let (x0, x1) = (
								dev(14.3 + f32::from(a) * w) as u32 + 2,
								dev(14.3 + f32::from(b) * w) as u32 - 2,
							);
							for y in y0..y1 {
								for x in x0..x1 {
									let alpha = pix.pixel(x, y).unwrap().alpha();
									assert_eq!(
										alpha, 255,
										"{shape:?} mirrored {mirrored} at ({x},{y}), cell {w}×{h} @{scale} \
										 shifted {shift}"
									);
								}
							}
						}
					}
				}
			}
		}
	}

	/// Divider lines are thin, crisp and stay off the bar's edges: a pixel
	/// or two wide, inset from its top and bottom, ending on pixel centers.
	#[test]
	fn divider_lines_are_thin_and_inset() {
		let s = strip(&[(3, A, false), (3, A, false)], false);
		for (h, scale, px) in [(24.0, 1.0, 1.0), (24.0, 2.0, 2.0), (17.0, 2.0, 1.0)] {
			let at = Cells { x: 0.0, top: 0.0, w: 8.4, h, scale };
			let prims = prims(PromptShape::Rounded, &s, at, 0.3, &|_| Rgba::new(0.2, 0.2, 0.2, 1.0));
			let Some(Prim::Line { points, width, .. }) =
				prims.iter().find(|p| matches!(p, Prim::Line { .. }))
			else {
				panic!("no divider line");
			};
			assert_eq!(*width * scale, px, "{h} @{scale}");
			let ys: Vec<f32> = points.iter().map(|p| p[1]).collect();
			let (top, bottom) = (ys[0], ys[2]);
			assert!(top >= h * 0.2 && bottom <= h * 0.8, "inset: {ys:?} of {h}");
			// A chevron: out to its point and back, within its column.
			assert!(points[1][0] > points[0][0] && points[2][0] == points[0][0], "{points:?}");
			assert!(points[0][0] >= 4.0 * 8.4 && points[1][0] <= 5.0 * 8.4, "{points:?}");
			if px == 1.0 {
				for v in [points[0][0], top, bottom] {
					assert_eq!((v * scale).fract(), 0.5, "{v} on a pixel center");
				}
			}
		}
	}

	/// A filled edge's mask carries its full side on into the block it
	/// belongs to, so the two overlap.
	#[test]
	fn a_filled_edge_overlaps_its_block() {
		let mut pix = Pixmap::new(9 + OVERLAP, 24).unwrap();
		rasterize_edge(RIGHT, Side::Left, &mut pix.as_mut());
		let alpha = |x: u32, y: u32| pix.pixel(x, y).unwrap().alpha();
		for y in 2..22 {
			assert_eq!(alpha(0, y), 255, "the overlap at row {y}");
			assert_eq!(alpha(OVERLAP, y), 255, "the base at row {y}");
		}
		assert!(alpha(9, 12) > 0 && alpha(9, 0) == 0, "the point");
		let mut pix = Pixmap::new(9 + OVERLAP, 24).unwrap();
		rasterize_edge(LEFT, Side::Right, &mut pix.as_mut());
		assert!((2..22).all(|y| pix.pixel(9, y).unwrap().alpha() == 255), "mirrored overlap");
		assert_eq!(Side::of(LOWER_RIGHT), Side::Right);
		assert_eq!(Side::of(UPPER_LEFT), Side::Left);
	}

	/// Snapped like the cells' backgrounds, so the edges meet them without a
	/// seam at any origin.
	#[test]
	fn the_sprite_box_is_snapped_like_the_backgrounds() {
		for scale in [1.0, 2.0, 1.5] {
			let snap = |v: f32| (v * scale).round() / scale;
			for x in [0.0, 3.3, 7.75, 101.6] {
				let rect = gfx::Rect::new(x, 12.4, 8.43, 23.0);
				let (b, size) = device_box(rect, scale).unwrap();
				assert_eq!((b.x, b.right()), (snap(x), snap(x + 8.43)));
				assert_eq!((b.y, b.bottom()), (snap(12.4), snap(35.4)));
				assert_eq!(size, [(b.w * scale).round() as u32, (b.h * scale).round() as u32]);
			}
		}
	}
}
